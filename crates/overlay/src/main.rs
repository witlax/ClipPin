#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 截图覆盖层：铺满虚拟桌面的置顶窗口，先把屏幕抓成位图当底，
//! 拖框选区 → 标注 → 复制 / 保存 / 贴图。
//!
//! 为什么不用 egui：覆盖层要在几千万像素上逐帧重绘、而且是「按一下热键必须立刻出现」；
//! 直接 GDI BitBlt + AlphaBlend 的常驻开销只有一张截图 + 一块后备缓冲，
//! 比临时拉起一个 OpenGL 上下文（~100MB 私有内存、首帧几百毫秒）划算得多。

mod annotate;
mod color_picker;
mod gdiplus;
mod glass;
mod handoff;
mod interaction;
mod scroll;
mod selection;
mod toolbar;
mod uia;

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use annotate::{ArrowStyle, LineStyle, Shape, ShapeHandle, Tool, EXTENDED_PALETTE, PALETTE};
use anyhow::{Context, Result};
use clippin_capture::dib::Dib;
use clippin_capture::screen::{save_image, Frame};
use clippin_core::config::Config;
use clippin_core::i18n::{self, is_en, tr};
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
    SetStretchBltMode, StretchBlt, UpdateWindow, BLENDFUNCTION, COLORONCOLOR, HALFTONE, HDC,
    HOLLOW_BRUSH, PAINTSTRUCT, PS_SOLID, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, SetFocus,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS_NAME: &str = "ClipPinOverlayWindow";

/// 工具栏收尾用：回投给自己，避免在按钮点击里直接销毁窗口。
const WM_FINISH: u32 = WM_APP + 1;
/// 滚动长截图：异步切入滚动穿透态（必须在释放 APP 锁后执行，避免 ShowWindow/UpdateWindow 同步触发 WM_PAINT 自锁死锁）。
const WM_START_SCROLL: u32 = WM_APP + 2;
/// 滚动长截图：异步退出滚动穿透态并收口拼接结果（同上，严禁持锁调用 ShowWindow/UpdateWindow）。
const WM_FINISH_SCROLL: u32 = WM_APP + 3;
/// 悬停气泡的定时器 id（鼠标停住时用它补一次重绘）
const TIMER_HOVER: usize = 1;
/// 滚动长截图轮询定时器：统一检测滚动稳定帧（兼容滚轮/触控板/PageDown/拖滚动条）与 Enter/Esc 结束。
const TIMER_SCROLL_POLL: usize = 2;
/// 文字输入框闪烁光标定时器（530ms 节拍）。
const TIMER_CARET: usize = 3;
/// 滚动穿透色键（中性近黑 RGB 1,2,3 → COLORREF 0x00030201）：绝不使用刺眼洋红，彻底杜绝闪红屏。
const SCROLL_COLORKEY_RGB: [u8; 3] = [1, 2, 3];
const SCROLL_COLORKEY_REF: u32 = 0x0003_0201;

// 直接用数值，避免 VIRTUAL_KEY(u16) 常量和 u32 的 iparam 匹配不上。
// 只有「取消 / 确认」这类不开放配置的键写在这里，其余都走 Config 的 key_shot_*。
const KEY_ESCAPE: u32 = 0x1B;
const KEY_RETURN: u32 = 0x0D;
const KEY_BRACKET_LEFT: u32 = 0xDB;
const KEY_BRACKET_RIGHT: u32 = 0xDD;
const KEY_DELETE: u32 = 0x2E;

/// SetWindowDisplayAffinity 的「不参与抓屏」标志（Win10 2004+）。
#[allow(dead_code)]
const WDA_EXCLUDE: u32 = 0x11;
/// DWMWA_EXTENDED_FRAME_BOUNDS：贴着视觉边界的窗口矩形，比 GetWindowRect 准。
const DWMWA_FRAME_BOUNDS: u32 = 9;

/// 滚动长截图穿透状态标志：供 WM_NCHITTEST 无锁判断是否返回 HTTRANSPARENT，
/// 让所有鼠标滚轮、触控板与滚动条拖动直接原生落到下方目标窗口，无需任何全局低层钩子。
static SCROLL_ON: AtomicBool = AtomicBool::new(false);
static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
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
    /// 最近一帧，用于 SAD 位移对齐及结束时补回底栏。
    last: Option<Dib>,
    /// 首帧的静态尾部是否已经从画布上裁掉。
    trimmed: bool,
    /// 检测到的稳定底栏高度（纵向）或右栏宽度（横向），结束拼接时补回一次。
    footer_px: i32,
    /// 正在等待动画落稳的候选帧。
    pending_probe: Option<Dib>,
    /// 连续未变化的轮询计数（达到 2 即确认画面落稳，开始拼接）。
    stable_ticks: u8,
    /// 进入滚动模式的时间（前 300ms 忽略按键防误触结束）。
    started_at: std::time::Instant,
    /// 已成功拼接的步数（用于预览提示）。
    steps: u32,
    /// 连续未匹配计数（用于提示“滚动过快”）。
    missed_ticks: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerDrag {
    Sv,
    Hue,
    TextOutlineWidth,
    TextBoxOpacity,
    TextBoxRadius,
    TextBoxPad,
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
    /// 文字编辑光标字符下标（0..=text_buf.chars().count()），支持方向键 / Home / End / 鼠标点击定位。
    text_caret: usize,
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
    /// 矩形是否圆角。
    rect_rounded: bool,
    /// 线条样式（实线 / 虚线 / 点线）。
    line_style: LineStyle,
    /// 箭头样式（实心 / 折线 / 双向）。
    arrow_style: ArrowStyle,
    /// 文字加粗。
    text_bold: bool,
    /// 文字斜体。
    text_italic: bool,
    /// 文字字体下标。
    text_font_idx: usize,
    /// 文字描边设置（对齐 PixPin）。
    text_outline: bool,
    text_outline_width: i32,
    text_outline_color: [u8; 3],
    /// 文本框设置（对齐 PixPin）。
    text_box: bool,
    text_box_opacity: u8,
    text_box_radius: i32,
    text_box_pad: i32,
    text_box_bg: [u8; 3],
    /// 文字编辑闪烁光标状态。
    caret_visible: bool,
    /// 序号空心圈样式。
    number_hollow: bool,
    /// 序号手动输入编辑缓冲（点击 `#1` 直接键入任意起始序号）。
    number_seq_edit: Option<String>,
    /// 马赛克模式：false = 像素马赛克，true = 平滑模糊。
    mosaic_blur: bool,
    /// 聚光灯形状：false = 矩形，true = 椭圆。
    spotlight_round: bool,
    /// 滚动长截图的累积状态。
    scroll: Option<Scroll>,
    /// 滚动长截图拼好的全分辨率结果，标注和剪裁导出都拿它当底图。
    scroll_result: Option<Dib>,
    /// 滚动长截图结束后的居中缩放预览区域（支持交互拖拽剪裁）。
    scroll_view: Option<(i32, i32, i32, i32)>,
    /// 滚动长截图结束时间戳（350ms 内屏蔽残留的 Enter/Esc，防止结束长截图瞬间误退出）。
    scroll_finished_at: Option<std::time::Instant>,
    /// 正在拖动/调整某个已有标注：(shapes 下标, 控制点, 上次鼠标位置)。
    shape_drag: Option<(usize, ShapeHandle, (i32, i32))>,
    /// 自定义 HSV 拾色器当前 (hue 0..360, sat 0..1, val 0..1)。
    picker_hsv: (f32, f32, f32),
    /// 打开自定义拾色器前的原颜色（点取消时恢复）。
    picker_orig: (usize, [u8; 3]),
    /// 正在拖动自定义拾色器的 SV 色板或色相滑轨。
    picker_drag: Option<PickerDrag>,
    /// 自定义拾色器中直接编辑 #RRGGBB 的输入缓冲。
    picker_hex_edit: Option<String>,
    /// 自定义拾色器格式切换：false = Hex，true = RGB。
    picker_hex_mode_rgb: bool,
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

    /// 当前选中的文字字体族名（从配置中的常用字体列表读取）。
    fn text_font_name(&self) -> String {
        let list = self.config.shot_font_list();
        list.get(self.text_font_idx % list.len().max(1))
            .cloned()
            .unwrap_or_else(|| "Microsoft YaHei UI".to_owned())
    }

    /// 当前颜色：前 5 个来自配置的常驻快捷色板，第 6 个是取色器或扩展 18 色调色板选中的颜色。
    fn color(&self) -> [u8; 3] {
        let pal = self.config.shot_palette();
        pal.get(self.color_index).copied().unwrap_or(self.custom)
    }

    /// 底图取样：滚动长截图剪裁预览时按缩放坐标反算到全分辨率拼接图，否则取冻结帧。
    fn sample(&self, sx: i32, sy: i32) -> [u8; 3] {
        match (&self.scroll_result, self.scroll_view) {
            (Some(result), Some(view)) => {
                let vw = (view.2 - view.0).max(1) as f32;
                let vh = (view.3 - view.1).max(1) as f32;
                let rx = (((sx - view.0) as f32 / vw) * result.width as f32).round() as i32;
                let ry = (((sy - view.1) as f32 / vh) * result.height as f32).round() as i32;
                result.pixel(
                    rx.clamp(0, result.width as i32 - 1),
                    ry.clamp(0, result.height as i32 - 1),
                )
            }
            (Some(result), None) => match self.sel {
                Some((x0, y0, _, _)) => result.pixel(sx - x0, sy - y0),
                None => self.canvas.pixel(sx, sy),
            },
            _ => self.canvas.pixel(sx, sy),
        }
    }

    /// 当前选区可移动/缩放的边界：长截图剪裁态限制在拼接图预览框内，否则为整个虚拟桌面。
    fn sel_bounds(&self) -> (i32, i32, i32, i32) {
        self.scroll_view.unwrap_or((0, 0, self.width, self.height))
    }

    /// 按控制点精度优先检测命中的已有标注（箭头按线段距离命中，框按 8 点/本体命中）。
    fn hit_shape_handle(&self, pt: (i32, i32)) -> Option<(usize, ShapeHandle)> {
        // 先优先检测当前选中图形的控制点，方便精确拖动端点/角点
        if let Some(idx) = self.selected {
            if let Some(shape) = self.shapes.get(idx) {
                let h = shape.hit_handle(pt, 9);
                if h != ShapeHandle::None {
                    return Some((idx, h));
                }
            }
        }
        self.shapes.iter().enumerate().rev().find_map(|(i, shape)| {
            let h = shape.hit_handle(pt, 8);
            (h != ShapeHandle::None).then_some((i, h))
        })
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
            app.hint = Some(tr("已收起弹层", "Popup closed").to_owned());
        }
        LayerStep::CancelText => {
            app.text_at = None;
            app.text_buf.clear();
            app.text_caret = 0;
            app.text_edit = None;
            app.ime_clear();
            app.dragging = false;
            app.hint = Some(tr("已取消文字输入", "Text input cancelled").to_owned());
        }
        LayerStep::CancelDraft => {
            app.draft = None;
            app.dragging = false;
            unsafe {
                ReleaseCapture();
            }
            app.hint = Some(tr("已取消当前草稿", "Draft cancelled").to_owned());
        }
        LayerStep::CancelObject => {
            app.selected = None;
            app.hint = Some(tr("已取消选中对象", "Deselected").to_owned());
        }
        LayerStep::ToMoveTool => {
            app.tool = Tool::Move;
            app.popup = None;
            app.selected = None;
            app.hint = Some(tr("已回到移动工具", "Switched to Move tool").to_owned());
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
            app.scroll_result = None;
            app.scroll_view = None;
            app.shape_drag = None;
            app.tool = Tool::Move;
            app.selected = None;
            app.draft = None;
            app.text_at = None;
            app.text_buf.clear();
            app.text_caret = 0;
            app.text_edit = None;
            app.dragging = false;
            app.popup = None;
            app.drag = None;
            app.toolbar_visible = false;
            app.exit_guard = false;
            app.discard_armed = false;
            app.hint = Some(
                tr(
                    "已退回重选，标注已保留（Ctrl+Z 可恢复）",
                    "Reselecting region (annotations kept, Ctrl+Z to restore)",
                )
                .to_owned(),
            );
        }
        LayerStep::DiscardGuard => {
            app.discard_armed = true;
            app.exit_guard = false;
            app.hint = Some(
                tr(
                    "标注已保留：再按一次右键/退出键放弃并退出",
                    "Annotations kept: press right-click or Esc again to discard & exit",
                )
                .to_owned(),
            );
        }
        LayerStep::GuardExit => {
            app.exit_guard = true;
            app.hint = Some(
                tr(
                    "还有未提交标注：再按 Esc 放弃并退出",
                    "Unsaved annotations: press Esc again to discard & exit",
                )
                .to_owned(),
            );
        }
        LayerStep::ExitScroll => {
            request_finish_scroll(hwnd);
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
    i18n::set_lang_str(&config.language);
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
        text_caret: 0,
        text_edit: None,
        selected: None,
        custom: PALETTE[0],
        picker_rgb_mode: false,
        shape_filled: false,
        rect_rounded: false,
        line_style: LineStyle::Solid,
        arrow_style: ArrowStyle::Solid,
        text_bold: true,
        text_italic: false,
        text_font_idx: 0,
        text_outline: false,
        text_outline_width: 2,
        text_outline_color: [0x11, 0x18, 0x27],
        text_box: false,
        text_box_opacity: 100,
        text_box_radius: 5,
        text_box_pad: 10,
        text_box_bg: [255, 255, 255],
        caret_visible: true,
        number_hollow: false,
        number_seq_edit: None,
        mosaic_blur: false,
        spotlight_round: false,
        scroll: None,
        scroll_result: None,
        scroll_view: None,
        scroll_finished_at: None,
        shape_drag: None,
        picker_hsv: (218.0, 0.9, 0.84),
        picker_orig: (3, PALETTE[3]),
        picker_drag: None,
        picker_hex_edit: None,
        picker_hex_mode_rgb: false,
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
        WM_START_SCROLL => {
            exec_start_scroll(hwnd);
            0
        }
        WM_FINISH_SCROLL => {
            exec_finish_scroll(hwnd);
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
            if let Some(app) = APP.get() {
                if let Ok(app) = app.lock() {
                    sync_ime_position(hwnd, &app);
                }
            }
            DefWindowProcW(hwnd, msg, iparam, lparam)
        }
        WM_IME_COMPOSITION => {
            if let Some(app) = APP.get() {
                if let Ok(app) = app.lock() {
                    sync_ime_position(hwnd, &app);
                }
            }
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
            } else if iparam == TIMER_CARET {
                let mut dirty = false;
                if let Some(app) = APP.get() {
                    if let Ok(mut app) = app.lock() {
                        if app.text_at.is_some() {
                            app.caret_visible = !app.caret_visible;
                            dirty = true;
                        } else {
                            KillTimer(hwnd, TIMER_CARET);
                        }
                    }
                }
                if dirty {
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            } else if iparam == TIMER_SCROLL_POLL {
                let mut should_finish = false;
                let mut kill_timer = false;
                let mut dirty = false;
                if let Some(app) = APP.get() {
                    if let Ok(mut app) = app.lock() {
                        if app.phase == Phase::Scrolling {
                            let elapsed_ms = app
                                .scroll
                                .as_ref()
                                .map(|s| s.started_at.elapsed().as_millis())
                                .unwrap_or(0);
                            if elapsed_ms >= 320 {
                                let enter_down =
                                    (GetAsyncKeyState(KEY_RETURN as i32) as u16 & 0x8000) != 0;
                                let esc_down =
                                    (GetAsyncKeyState(KEY_ESCAPE as i32) as u16 & 0x8000) != 0;
                                if enter_down || esc_down {
                                    should_finish = true;
                                }
                            }
                            if !should_finish && poll_scroll_frame(&mut app) {
                                dirty = true;
                            }
                        } else {
                            kill_timer = true;
                        }
                    }
                }
                if kill_timer {
                    KillTimer(hwnd, TIMER_SCROLL_POLL);
                } else if should_finish {
                    exec_finish_scroll(hwnd);
                } else if dirty {
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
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
                    // 滑杆拖动：按指针位置换算线宽/字号（1..=12），同时实时同步到已选中的标注
                    if app.slider_drag {
                        let value = toolbar::layout(&app)
                            .and_then(|bar| toolbar::slider_value_at(&bar, pt.0));
                        if let Some(v) = value {
                            app.width_px = v;
                            if let Some(idx) = app.selected {
                                if let Some(s) = app.shapes.get_mut(idx) {
                                    s.width = v;
                                    if s.tool == Tool::Text {
                                        s.sync_text_bounds();
                                    }
                                }
                            }
                        }
                    }
                    // 自定义 HSV 拾色器拖动（2D SV 色板 / 水平色相滑轨）
                    if let Some(pdrag) = app.picker_drag {
                        if let Some(bar) = toolbar::layout(&app) {
                            update_picker_drag(&mut app, &bar, pdrag, pt);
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
                        let bounds = app.sel_bounds();
                        let rect = selection::update_drag(
                            drag,
                            pt,
                            bounds,
                            mods_from_keys(),
                            space_down(),
                        );
                        app.sel = Some(rect);
                    }
                    // 已有标注拖拽：移动位置、拖 8 点/4 角缩放、顶部圆柄旋转（按住 Shift 15° 吸附）、拖箭头首尾点
                    if let Some((index, handle, last)) = app.shape_drag {
                        let dx = pt.0 - last.0;
                        let dy = pt.1 - last.1;
                        let snap = shift_down();
                        if let Some(shape) = app.shapes.get_mut(index) {
                            shape.apply_drag_ext(handle, dx, dy, pt, snap);
                        }
                        app.shape_drag = Some((index, handle, pt));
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
                                if btn != Btn::Opt(toolbar::Opt::NumberSeqVal) {
                                    commit_number_seq_edit(&mut app);
                                }
                                if btn != Btn::PickerHex {
                                    commit_picker_hex(&mut app);
                                }
                                if btn == Btn::Slider {
                                    if let Some(v) = toolbar::slider_value_at(&bar, pt.0) {
                                        app.width_px = v;
                                    }
                                    app.slider_drag = true;
                                    SetCapture(hwnd);
                                } else if let Some(pdrag) = match btn {
                                    Btn::PickerSv => Some(PickerDrag::Sv),
                                    Btn::PickerHue => Some(PickerDrag::Hue),
                                    Btn::TextOutlineSlider => Some(PickerDrag::TextOutlineWidth),
                                    Btn::TextBoxOpacitySlider => Some(PickerDrag::TextBoxOpacity),
                                    Btn::TextBoxRadiusSlider => Some(PickerDrag::TextBoxRadius),
                                    Btn::TextBoxPadSlider => Some(PickerDrag::TextBoxPad),
                                    _ => None,
                                } {
                                    app.picker_drag = Some(pdrag);
                                    update_picker_drag(&mut app, &bar, pdrag, pt);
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
                                commit_number_seq_edit(&mut app);
                                commit_picker_hex(&mut app);
                                app.bar_drag = Some(pt);
                                handled = true;
                                SetCapture(hwnd);
                            } else if bar.contains(pt) {
                                // 点底板空白处：提交数值输入并吃掉点击，不动笔
                                commit_size_edit(&mut app);
                                commit_number_seq_edit(&mut app);
                                commit_picker_hex(&mut app);
                                handled = true;
                            } else {
                                commit_size_edit(&mut app);
                                commit_number_seq_edit(&mut app);
                                commit_picker_hex(&mut app);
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
                                if let Some(prev) = editing_text_preview_shape(&app) {
                                    let (bx0, by0, bx1, by1) =
                                        annotate::text_editing_box_rect(&prev, app.text_buf.is_empty());
                                    if pt.0 >= bx0 - 4
                                        && pt.0 <= bx1 + 4
                                        && pt.1 >= by0 - 4
                                        && pt.1 <= by1 + 4
                                    {
                                        // 点在正在编辑的输入框内部：精准把光标落到点击字符处，绝不提交或误拖拽！
                                        let pad = if prev.text_box {
                                            prev.text_box_pad.clamp(2, 24)
                                        } else {
                                            0
                                        };
                                        let out_pad = if prev.text_outline {
                                            prev.text_outline_width.clamp(1, 6)
                                        } else {
                                            0
                                        };
                                        let rel_x = pt.0 - (bx0 + pad + out_pad + 2);
                                        let rel_y = pt.1 - (by0 + pad + out_pad);
                                        app.text_caret = annotate::hit_test_text_caret(
                                            &app.text_buf,
                                            rel_x,
                                            rel_y,
                                            prev.width + 12,
                                            prev.bold,
                                            prev.italic,
                                            &prev.font_name,
                                        );
                                        app.caret_visible = true;
                                        SetTimer(hwnd, TIMER_CARET, 530, None);
                                        sync_ime_position(hwnd, &app);
                                        InvalidateRect(hwnd, std::ptr::null(), 0);
                                        return 0;
                                    }
                                }
                                if let Some(drag) = on_edge {
                                    commit_text(&mut app);
                                    app.drag = Some(drag);
                                    app.dragging = true;
                                    SetCapture(hwnd);
                                    SetCursor(cursor_for_app(&app, pt));
                                } else if let Some((idx, handle)) = app.selected.and_then(|idx| {
                                    let shape = app.shapes.get(idx)?;
                                    let h = shape.hit_handle(pt, 9);
                                    if h == ShapeHandle::None || app.tool == Tool::Eraser {
                                        return None;
                                    }
                                    // 切换到其他绘制工具（如从矩形切画笔）后，点图形本体不再劫持为拖动；
                                    // 只有「移动工具」、同一工具的边框/本体、或明确拖拽控制点时才调整选中图形。
                                    if h == ShapeHandle::Body
                                        && app.tool != Tool::Move
                                        && shape.tool != app.tool
                                    {
                                        return None;
                                    }
                                    Some((idx, h))
                                }) {
                                    // 任何工具下点中当前选中标注的控制点/本体均可直接拖拽移动/缩放/改箭头方向
                                    commit_text(&mut app);
                                    app.shape_drag = Some((idx, handle, pt));
                                    app.dragging = true;
                                    SetCapture(hwnd);
                                    SetCursor(cursor_for_app(&app, pt));
                                } else {
                                    match app.tool {
                                        Tool::Move => {
                                            // 移动模式下优先点选并拖拽任意已有标注（框、箭头、画笔、文字、序号、贴纸）
                                            if let Some((index, handle)) = app.hit_shape_handle(pt) {
                                                commit_text(&mut app);
                                                app.selected = Some(index);
                                                app.shape_drag = Some((index, handle, pt));
                                                app.dragging = true;
                                                SetCapture(hwnd);
                                                SetCursor(cursor_for_app(&app, pt));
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
                                            // 点到已有文字就接着改（完整恢复描边与文本框样式），空白处新建并启动闪烁光标
                                            let hit = app.hit_text(pt);
                                            commit_text(&mut app);
                                            if let Some(index) = hit {
                                                let s = app.shapes[index].clone();
                                                app.width_px = s.width;
                                                app.text_bold = s.bold;
                                                app.text_italic = s.italic;
                                                app.text_outline = s.text_outline;
                                                app.text_outline_width = s.text_outline_width;
                                                app.text_outline_color = s.text_outline_color;
                                                app.text_box = s.text_box;
                                                app.text_box_opacity = s.text_box_opacity;
                                                app.text_box_radius = s.text_box_radius;
                                                app.text_box_pad = s.text_box_pad;
                                                app.text_box_bg = s.text_box_bg;
                                                if let Some(pos) = app
                                                    .config
                                                    .shot_font_list()
                                                    .iter()
                                                    .position(|f| f.eq_ignore_ascii_case(&s.font_name))
                                                {
                                                    app.text_font_idx = pos;
                                                }
                                                app.selected = Some(index);
                                                app.text_edit = Some(index);
                                                app.text_at = Some(s.a);
                                                let pad = if s.text_box {
                                                    s.text_box_pad.clamp(2, 24)
                                                } else {
                                                    0
                                                };
                                                let out_pad = if s.text_outline {
                                                    s.text_outline_width.clamp(1, 6)
                                                } else {
                                                    0
                                                };
                                                app.text_caret = annotate::hit_test_text_caret(
                                                    &s.text,
                                                    pt.0 - (s.a.0 + pad + out_pad + 2),
                                                    pt.1 - (s.a.1 + pad + out_pad),
                                                    s.width + 12,
                                                    s.bold,
                                                    s.italic,
                                                    &s.font_name,
                                                );
                                                app.text_buf = s.text;
                                            } else {
                                                app.selected = None;
                                                app.text_edit = None;
                                                app.text_at = Some(pt);
                                                app.text_buf.clear();
                                                app.text_caret = 0;
                                            }
                                            app.caret_visible = true;
                                            SetTimer(hwnd, TIMER_CARET, 530, None);
                                            sync_ime_position(hwnd, &app);
                                        }
                                        Tool::Number => {
                                            // 序号是「点一下放一个」，不需要拖
                                            commit_text(&mut app);
                                            let mut shape =
                                                Shape::new(Tool::Number, pt, app.color(), app.width_px);
                                            shape.text = app.next_number.to_string();
                                            shape.hollow_number = app.number_hollow;
                                            app.next_number += 1;
                                            push_shape(&mut app, shape);
                                            app.selected = Some(app.shapes.len() - 1);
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
                                                    Some(
                            tr(
                                "贴纸已放下：拖动可调整位置，Delete 可删除",
                                "Sticker placed: drag to move, Delete to remove",
                            )
                            .to_owned(),
                        );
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
                                            app.hint = Some(if is_en() {
                        format!("Picked color {text} (copied to clipboard)")
                    } else {
                        format!("已取色 {text}（已复制到剪贴板）")
                    });
                                            app.selected = None;
                                        }
                                        _ => {
                                            commit_text(&mut app);
                                            app.selected = None;
                                            let mut shape =
                                                Shape::new(app.tool, pt, app.color(), app.width_px);
                                            shape.b = pt;
                                            shape.filled = app.shape_filled;
                                            shape.rounded = app.rect_rounded;
                                            shape.line_style = app.line_style;
                                            shape.arrow_style = app.arrow_style;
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
                    let was_picker_drag = app.picker_drag.take().is_some();
                    let finished_drag = app.drag.take();
                    let finished_shape_drag = app.shape_drag.take();
                    if app.sticker_drag.take().is_some() {
                        app.selected = app.hit_shape(pt);
                    }
                    if let Some((idx, _, _)) = finished_shape_drag {
                        app.selected = Some(idx);
                    }

                    ReleaseCapture();
                    if was_bar_drag || was_slider || was_picker_drag || finished_shape_drag.is_some() {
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
                                    // 刚画完的框/箭头/马赛克/聚光灯自动进入选中态，立刻可拖手柄微调大小或方向
                                    if matches!(
                                        app.shapes.last().map(|s| s.tool),
                                        Some(
                                            Tool::Rect
                                                | Tool::Ellipse
                                                | Tool::Arrow
                                                | Tool::Mosaic
                                                | Tool::Spotlight
                                        )
                                    ) {
                                        app.selected = Some(app.shapes.len() - 1);
                                    }
                                } else {
                                    // 点一下 = 选中已有标注，可拖手柄调整或按 Delete 删除
                                    app.selected = app.hit_shape_handle(pt).map(|(i, _)| i);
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
                        // 双击已有文字标注：直接进入重新编辑，不触发双击复制
                        if !over_bar {
                            if let Some(index) = app.hit_text(pt) {
                                commit_text(&mut app);
                                let (at, text, w, bold, italic, font_name) = {
                                    let s = &app.shapes[index];
                                    (s.a, s.text.clone(), s.width, s.bold, s.italic, s.font_name.clone())
                                };
                                app.width_px = w;
                                app.text_bold = bold;
                                app.text_italic = italic;
                                if let Some(pos) = app
                                    .config
                                    .shot_font_list()
                                    .iter()
                                    .position(|f| f.eq_ignore_ascii_case(&font_name))
                                {
                                    app.text_font_idx = pos;
                                }
                                app.tool = Tool::Text;
                                app.selected = Some(index);
                                app.text_edit = Some(index);
                                app.text_at = Some(at);
                                app.text_buf = text;
                                InvalidateRect(hwnd, std::ptr::null(), 0);
                                return 0;
                            }
                        }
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
                            app.hint = Some(tr("已收起弹层", "Popup closed").to_owned());
                        }
                        LayerStep::CancelText => {
                            app.text_at = None;
                            app.text_buf.clear();
                            app.text_edit = None;
                            app.dragging = false;
                            app.hint = Some(tr("已取消文字输入", "Text input cancelled").to_owned());
                        }
                        LayerStep::CancelDraft => {
                            app.draft = None;
                            app.dragging = false;
                            ReleaseCapture();
                            app.hint = Some(tr("已取消当前草稿", "Draft cancelled").to_owned());
                        }
                        LayerStep::CancelObject => {
                            app.selected = None;
                            app.hint = Some(tr("已取消选中对象", "Deselected").to_owned());
                        }
                        LayerStep::ToMoveTool => {
                            app.tool = Tool::Move;
                            app.popup = None;
                            app.selected = None;
                            app.hint = Some(tr("已回到移动工具", "Switched to Move tool").to_owned());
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
                            app.scroll_result = None;
                            app.scroll_view = None;
                            app.shape_drag = None;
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
                            app.hint = Some(
                                tr(
                                    "已退回重选，标注已保留（Ctrl+Z 可恢复）",
                                    "Reselecting region (annotations kept, Ctrl+Z to restore)",
                                )
                                .to_owned(),
                            );
                        }
                        LayerStep::DiscardGuard => {
                            app.discard_armed = true;
                            app.exit_guard = false;
                            app.hint = Some(
                                tr(
                                    "标注已保留：再按一次右键放弃并退出",
                                    "Annotations kept: right-click again to discard & exit",
                                )
                                .to_owned(),
                            );
                        }
                        LayerStep::ExitScroll => {
                            request_finish_scroll(hwnd);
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
                    // 长截图刚退出后的 350ms 内屏蔽残留的 Enter/Esc，避免松手瞬间误提交或误退出
                    if app
                        .scroll_finished_at
                        .is_some_and(|t| t.elapsed().as_millis() < 350)
                        && (key == KEY_RETURN || key == KEY_ESCAPE)
                    {
                        return 0;
                    }
                    if ime {
                        // 中文输入法组合期间所有按键（含候选回车/数字）都交给输入法窗口处理，
                        // 不能在这里吞掉，否则候选无法选、汉字永远上不了屏。
                        pass_to_def = true;
                    } else if app.picker_hex_edit.is_some() {
                        // 自定义拾色器 HEX 直接输入模式
                        if key == KEY_ESCAPE {
                            app.picker_hex_edit = None;
                        } else if key == KEY_RETURN {
                            commit_picker_hex(&mut app);
                        } else {
                            pass_to_def = true;
                        }
                    } else if app.number_seq_edit.is_some() {
                        if key == KEY_ESCAPE {
                            app.number_seq_edit = None;
                        } else if key == KEY_RETURN {
                            commit_number_seq_edit(&mut app);
                        } else {
                            pass_to_def = true;
                        }
                    } else if app.size_edit.is_some() {
                        // 次级栏字号/线宽直接输入模式：Esc 取消、Enter 确认、数字/退格交给 WM_CHAR
                        if key == KEY_ESCAPE {
                            app.size_edit = None;
                            app.hint = Some(tr("已取消数值输入", "Size input cancelled").to_owned());
                        } else if key == KEY_RETURN {
                            commit_size_edit(&mut app);
                        } else {
                            pass_to_def = true;
                        }
                    } else if app.text_at.is_some() {
                        // 文字编辑：方向键 / Home / End 移动光标，Delete 前删，Shift+Enter 换行，Enter 提交，Esc 取消；
                        // 编辑态严格消费方向键，绝不穿透移动截图选区框！
                        let a: &mut App = &mut app;
                        a.caret_visible = true;
                        SetTimer(hwnd, TIMER_CARET, 530, None);
                        match key {
                            KEY_ESCAPE => {
                                a.text_at = None;
                                a.text_buf.clear();
                                a.text_caret = 0;
                                a.text_edit = None;
                                KillTimer(hwnd, TIMER_CARET);
                                a.hint =
                                    Some(tr("已取消文字输入", "Text input cancelled").to_owned());
                            }
                            KEY_RETURN if shift => {
                                annotate::caret_insert_char(
                                    &mut a.text_buf,
                                    &mut a.text_caret,
                                    '\n',
                                    400,
                                );
                            }
                            KEY_RETURN => {
                                commit_text(a);
                                KillTimer(hwnd, TIMER_CARET);
                            }
                            0x25 => {
                                // VK_LEFT
                                annotate::caret_move_left(&mut a.text_caret);
                            }
                            0x27 => {
                                // VK_RIGHT
                                annotate::caret_move_right(&a.text_buf, &mut a.text_caret);
                            }
                            0x26 => {
                                // VK_UP
                                annotate::caret_move_vertical(
                                    &a.text_buf,
                                    &mut a.text_caret,
                                    true,
                                );
                            }
                            0x28 => {
                                // VK_DOWN
                                annotate::caret_move_vertical(
                                    &a.text_buf,
                                    &mut a.text_caret,
                                    false,
                                );
                            }
                            0x24 => {
                                // VK_HOME
                                annotate::caret_move_home(&a.text_buf, &mut a.text_caret, ctrl);
                            }
                            0x23 => {
                                // VK_END
                                annotate::caret_move_end(&a.text_buf, &mut a.text_caret, ctrl);
                            }
                            KEY_DELETE => {
                                annotate::caret_delete(&mut a.text_buf, &mut a.text_caret);
                            }
                            0x56 if ctrl => {
                                // Ctrl+V：在当前光标处粘贴剪贴板文本（保留换行）
                                if let Some(text) = clipboard::read_text() {
                                    annotate::caret_insert_str(
                                        &mut a.text_buf,
                                        &mut a.text_caret,
                                        &text,
                                        400,
                                    );
                                }
                            }
                            _ => {
                                pass_to_def = true;
                            }
                        }
                        if a.text_at.is_some() {
                            sync_ime_position(hwnd, a);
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
                                app.hint = Some(tr("已收起弹层", "Popup closed").to_owned());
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
                                    app.hint = Some(
                                        tr(
                                            "标注已保留：再按一次返回键放弃并退出",
                                            "Annotations kept: press Back again to discard & exit",
                                        )
                                        .to_owned(),
                                    );
                                } else if before.phase == UiPhase::Selecting {
                                    quit = true;
                                } else {
                                    let step = interaction::right_click_step(&before);
                                    quit = apply_layer_to_app(&mut app, &before, step, hwnd);
                                }
                            }
                            ShotAction::Confirm => {
                                if before.phase == UiPhase::Scrolling {
                                    request_finish_scroll(hwnd);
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
                                if !request_start_scroll(&mut app, hwnd) {
                                    app.hint = Some(
                                        tr(
                                            "长截图需要先框选一块区域",
                                            "Select a region first to start scroll capture",
                                        )
                                        .to_owned(),
                                    );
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
                                        app.hint = Some(tr("已恢复标注", "Annotations restored").to_owned());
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
                                app.hint = Some(tr("已取消选中对象", "Deselected").to_owned());
                            }
                            ShotAction::Fullscreen => {
                                let rect = current_monitor_rect(&app, app.cursor);
                                if rect.2 - rect.0 > 1 && rect.3 - rect.1 > 1 {
                                    app.sel = Some(rect);
                                    app.phase = Phase::Annotating;
                                    app.tool = Tool::Move;
                                    app.toolbar_visible = true;
                                    app.screen_stage = 1;
                                    app.hint = Some(
                                        tr(
                                            "已选中当前屏（再按选虚拟桌面）",
                                            "Current screen selected (press again for all monitors)",
                                        )
                                        .to_owned(),
                                    );
                                }
                            }
                            ShotAction::VirtualDesktop => {
                                app.sel = Some((0, 0, app.width, app.height));
                                app.phase = Phase::Annotating;
                                app.tool = Tool::Move;
                                app.toolbar_visible = true;
                                app.screen_stage = 2;
                                app.hint = Some(tr("已选中虚拟桌面", "All monitors selected").to_owned());
                            }
                            ShotAction::Nudge => {
                                if let Some(sel) = app.sel {
                                    let bounds = app.sel_bounds();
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
                                    let bounds = app.sel_bounds();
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
                                    tr("工具栏已显示", "Toolbar shown").to_owned()
                                } else {
                                    tr(
                                        "工具栏已隐藏，按空格再显示",
                                        "Toolbar hidden (press Space to show)",
                                    )
                                    .to_owned()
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
                                            tr("取色格式已切换为 RGB", "Color format: RGB").to_owned()
                                        } else {
                                            tr("取色格式已切换为 HEX", "Color format: HEX").to_owned()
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
                                        app.hint = Some(if is_en() {
                                            format!("Copied {text} (Esc to exit or keep selecting)")
                                        } else {
                                            format!("已复制色值 {text}（按 Esc 退出或继续选区）")
                                        });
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
                    let a: &mut App = &mut app;
                    if a.text_at.is_some() {
                        if let Some(c) = char::from_u32(ch) {
                            if !c.is_control()
                                && annotate::caret_insert_char(
                                    &mut a.text_buf,
                                    &mut a.text_caret,
                                    c,
                                    400,
                                )
                            {
                                a.caret_visible = true;
                                SetTimer(hwnd, TIMER_CARET, 530, None);
                                sync_ime_position(hwnd, a);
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
                    if let Some(buf) = app.picker_hex_edit.as_mut() {
                        match ch {
                            8 => {
                                buf.pop();
                                dirty = true;
                            }
                            13 => {
                                commit_picker_hex(&mut app);
                                dirty = true;
                            }
                            b if (b == b'#' as u32
                                || (b'0' as u32..=b'9' as u32).contains(&b)
                                || (b'a' as u32..=b'f' as u32).contains(&b)
                                || (b'A' as u32..=b'F' as u32).contains(&b)
                                || b == b',' as u32
                                || b == b' ' as u32)
                                && buf.len() < 15 =>
                            {
                                buf.push(b as u8 as char);
                                dirty = true;
                            }
                            _ => {}
                        }
                    } else if let Some(buf) = app.number_seq_edit.as_mut() {
                        match ch {
                            8 => {
                                buf.pop();
                                dirty = true;
                            }
                            13 => {
                                commit_number_seq_edit(&mut app);
                                dirty = true;
                            }
                            b if (b'0' as u32..=b'9' as u32).contains(&b) && buf.len() < 3 => {
                                buf.push(b as u8 as char);
                                dirty = true;
                            }
                            _ => {}
                        }
                    } else if let Some(buf) = app.size_edit.as_mut() {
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
                        let a: &mut App = &mut app;
                        a.caret_visible = true;
                        SetTimer(hwnd, TIMER_CARET, 530, None);
                        match ch {
                            8 => {
                                dirty = annotate::caret_backspace(
                                    &mut a.text_buf,
                                    &mut a.text_caret,
                                );
                            }
                            13 => {
                                // Enter / Shift+Enter 已在 WM_KEYDOWN 精准处理，此处不重复插入换行
                            }
                            32..=0xFFFF => {
                                if let Some(c) = char::from_u32(ch) {
                                    if c != '\r' && c != '\n' {
                                        dirty = annotate::caret_insert_char(
                                            &mut a.text_buf,
                                            &mut a.text_caret,
                                            c,
                                            400,
                                        );
                                    }
                                }
                            }
                            _ => {}
                        }
                        if dirty {
                            sync_ime_position(hwnd, a);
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
                            // 滚动模式下覆盖层完全鼠标穿透（WS_EX_TRANSPARENT + HTTRANSPARENT），滚轮直接进入目标窗口
                        }
                        _ => {}
                    }
                }
            }
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_NCHITTEST => {
            // 滚动模式下无锁返回 HTTRANSPARENT：系统鼠标路由（含滚轮与滚动条拖动）直接落到下方窗口，
            // 且完全不碰 APP 互斥锁，杜绝窗口样式切换期间的任何重入死锁。
            if SCROLL_ON.load(Ordering::Relaxed) {
                return HTTRANSPARENT as isize;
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
            SCROLL_ON.store(false, Ordering::SeqCst);
            KillTimer(hwnd, TIMER_SCROLL_POLL);
            KillTimer(hwnd, TIMER_HOVER);
            KillTimer(hwnd, TIMER_CARET);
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

unsafe fn cursor_for_shape_handle(handle: ShapeHandle) -> Option<HCURSOR> {
    match handle {
        ShapeHandle::TopLeft | ShapeHandle::BottomRight => {
            Some(LoadCursorW(std::ptr::null_mut(), IDC_SIZENWSE))
        }
        ShapeHandle::TopRight | ShapeHandle::BottomLeft => {
            Some(LoadCursorW(std::ptr::null_mut(), IDC_SIZENESW))
        }
        ShapeHandle::Top | ShapeHandle::Bottom => {
            Some(LoadCursorW(std::ptr::null_mut(), IDC_SIZENS))
        }
        ShapeHandle::Left | ShapeHandle::Right => {
            Some(LoadCursorW(std::ptr::null_mut(), IDC_SIZEWE))
        }
        ShapeHandle::Start | ShapeHandle::End | ShapeHandle::Rotate => {
            Some(LoadCursorW(std::ptr::null_mut(), IDC_HAND))
        }
        ShapeHandle::Body => Some(LoadCursorW(std::ptr::null_mut(), IDC_SIZEALL)),
        ShapeHandle::None => None,
    }
}

/// 统一计算当前鼠标指针样式（`WM_MOUSEMOVE` 与 `WM_SETCURSOR` 共享）。
unsafe fn cursor_for_app(app: &App, pt: (i32, i32)) -> HCURSOR {
    if app.bar_drag.is_some() || app.sticker_drag.is_some() {
        return LoadCursorW(std::ptr::null_mut(), IDC_SIZEALL);
    }
    if let Some((_, handle, _)) = app.shape_drag {
        if let Some(c) = cursor_for_shape_handle(handle) {
            return c;
        }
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
        if let Some(prev) = editing_text_preview_shape(app) {
            let (bx0, by0, bx1, by1) =
                annotate::text_editing_box_rect(&prev, app.text_buf.is_empty());
            if pt.0 >= bx0 - 4 && pt.0 <= bx1 + 4 && pt.1 >= by0 - 4 && pt.1 <= by1 + 4 {
                return LoadCursorW(std::ptr::null_mut(), IDC_IBEAM);
            }
        }
        if let Some(sel) = app.sel {
            let handle = selection::hit_handle(sel, pt, HANDLE_HIT_PX);
            if let Some(c) = cursor_for_handle(handle) {
                return c;
            }
        }
        // 悬停在当前选中图形的控制点/本体上时给出对应缩放/拖动手势
        if let Some(idx) = app.selected {
            if let Some(shape) = app.shapes.get(idx) {
                if app.tool != Tool::Eraser {
                    let h = shape.hit_handle(pt, 9);
                    if let Some(c) = cursor_for_shape_handle(h) {
                        return c;
                    }
                }
            }
        }
        if app.tool == Tool::Move {
            if let Some((_, h)) = app.hit_shape_handle(pt) {
                if let Some(c) = cursor_for_shape_handle(h) {
                    return c;
                }
            }
        }
        if let Some(sel) = app.sel {
            let handle = selection::hit_handle(sel, pt, HANDLE_HIT_PX);
            if handle == selection::Handle::Inside {
                if app.tool == Tool::Move {
                    return LoadCursorW(std::ptr::null_mut(), IDC_SIZEALL);
                }
                if app.tool == Tool::Text {
                    return LoadCursorW(std::ptr::null_mut(), IDC_IBEAM);
                }
                if app.tool == Tool::Number {
                    return LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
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

fn top_window_at_point(hwnd_self: HWND, pt: POINT, origin: (i32, i32)) -> Option<WindowHit> {
    unsafe {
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

fn top_window_under_cursor(hwnd_self: HWND, origin: (i32, i32)) -> Option<WindowHit> {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt) == 0 {
            return None;
        }
        top_window_at_point(hwnd_self, pt, origin)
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
    if let Some(idx) = app.selected {
        if let Some(s) = app.shapes.get_mut(idx) {
            s.width = app.width_px;
            if s.tool == Tool::Text {
                s.sync_text_bounds();
            }
        }
    }
}

fn commit_picker_hex(app: &mut App) {
    let Some(raw) = app.picker_hex_edit.take() else {
        return;
    };
    let s = raw.trim();
    let parsed = clippin_core::config::parse_hex_rgb(s).or_else(|| {
        // 也支持直接输入 `216, 74, 47`
        let nums: Vec<u8> = s
            .split([',', ' '])
            .filter(|t| !t.is_empty())
            .filter_map(|t| t.parse::<u8>().ok())
            .collect();
        (nums.len() == 3).then(|| [nums[0], nums[1], nums[2]])
    });
    if let Some(rgb) = parsed {
        app.picker_hsv = color_picker::rgb_to_hsv(rgb);
        app.custom = rgb;
        app.color_index = PALETTE.len();
        if let Some(idx) = app.selected {
            if let Some(sh) = app.shapes.get_mut(idx) {
                sh.color = rgb;
            }
        }
    }
}

fn update_picker_drag(app: &mut App, bar: &toolbar::Bar, drag: PickerDrag, pt: (i32, i32)) {
    let Some((_, _, items)) = &bar.pop else {
        return;
    };
    match drag {
        PickerDrag::Sv => {
            if let Some((_, r)) = items.iter().find(|(b, _)| *b == Btn::PickerSv) {
                let s = ((pt.0 - r.0) as f32 / (r.2 - r.0 - 1).max(1) as f32).clamp(0.0, 1.0);
                let v = (1.0 - (pt.1 - r.1) as f32 / (r.3 - r.1 - 1).max(1) as f32).clamp(0.0, 1.0);
                app.picker_hsv.1 = s;
                app.picker_hsv.2 = v;
            }
        }
        PickerDrag::Hue => {
            if let Some((_, r)) = items.iter().find(|(b, _)| *b == Btn::PickerHue) {
                let h = ((pt.0 - r.0) as f32 / (r.2 - r.0 - 1).max(1) as f32).clamp(0.0, 1.0) * 359.5;
                app.picker_hsv.0 = h;
            }
        }
        PickerDrag::TextOutlineWidth => {
            if let Some((_, r)) = items.iter().find(|(b, _)| *b == Btn::TextOutlineSlider) {
                let t = ((pt.0 - r.0) as f32 / (r.2 - r.0 - 1).max(1) as f32).clamp(0.0, 1.0);
                app.text_outline = true;
                app.text_outline_width = (1.0 + t * 5.0).round() as i32;
                sync_selected_text_style(app);
            }
            return;
        }
        PickerDrag::TextBoxOpacity => {
            if let Some((_, r)) = items.iter().find(|(b, _)| *b == Btn::TextBoxOpacitySlider) {
                let t = ((pt.0 - r.0) as f32 / (r.2 - r.0 - 1).max(1) as f32).clamp(0.0, 1.0);
                app.text_box = true;
                app.text_box_opacity = (t * 100.0).round() as u8;
                sync_selected_text_style(app);
            }
            return;
        }
        PickerDrag::TextBoxRadius => {
            if let Some((_, r)) = items.iter().find(|(b, _)| *b == Btn::TextBoxRadiusSlider) {
                let t = ((pt.0 - r.0) as f32 / (r.2 - r.0 - 1).max(1) as f32).clamp(0.0, 1.0);
                app.text_box = true;
                app.text_box_radius = (t * 20.0).round() as i32;
                sync_selected_text_style(app);
            }
            return;
        }
        PickerDrag::TextBoxPad => {
            if let Some((_, r)) = items.iter().find(|(b, _)| *b == Btn::TextBoxPadSlider) {
                let t = ((pt.0 - r.0) as f32 / (r.2 - r.0 - 1).max(1) as f32).clamp(0.0, 1.0);
                app.text_box = true;
                app.text_box_pad = (2.0 + t * 22.0).round() as i32;
                sync_selected_text_style(app);
            }
            return;
        }
    }
    let rgb = color_picker::hsv_to_rgb(app.picker_hsv.0, app.picker_hsv.1, app.picker_hsv.2);
    app.custom = rgb;
    app.color_index = PALETTE.len();
    app.picker_hex_edit = None;
    if let Some(idx) = app.selected {
        if let Some(sh) = app.shapes.get_mut(idx) {
            sh.color = rgb;
        }
    }
}

fn sync_selected_text_style(app: &mut App) {
    let bold = app.text_bold;
    let italic = app.text_italic;
    let font_name = app.text_font_name();
    let outline = app.text_outline;
    let outline_w = app.text_outline_width;
    let outline_col = app.text_outline_color;
    let tbox = app.text_box;
    let tbox_op = app.text_box_opacity;
    let tbox_rad = app.text_box_radius;
    let tbox_pad = app.text_box_pad;
    let tbox_bg = app.text_box_bg;
    if let Some(idx) = app.selected {
        if let Some(s) = app.shapes.get_mut(idx) {
            if s.tool == Tool::Text {
                s.bold = bold;
                s.italic = italic;
                s.font_name = font_name;
                s.text_outline = outline;
                s.text_outline_width = outline_w;
                s.text_outline_color = outline_col;
                s.text_box = tbox;
                s.text_box_opacity = tbox_op;
                s.text_box_radius = tbox_rad;
                s.text_box_pad = tbox_pad;
                s.text_box_bg = tbox_bg;
                s.sync_text_bounds();
            }
        }
    }
}

fn commit_number_seq_edit(app: &mut App) {
    let Some(buf) = app.number_seq_edit.take() else {
        return;
    };
    if let Ok(v) = buf.trim().parse::<u32>() {
        app.next_number = v.clamp(1, 999);
        app.hint = Some(if is_en() {
            format!("Next number set to {}", app.next_number)
        } else {
            format!("下一个序号已设为 {}", app.next_number)
        });
    }
}

fn editing_text_preview_shape(app: &App) -> Option<Shape> {
    let at = app.text_at?;
    let mut prev = Shape::new(Tool::Text, at, app.color(), app.width_px);
    prev.bold = app.text_bold;
    prev.italic = app.text_italic;
    prev.font_name = app.text_font_name();
    prev.text_outline = app.text_outline;
    prev.text_outline_width = app.text_outline_width;
    prev.text_outline_color = app.text_outline_color;
    prev.text_box = app.text_box;
    prev.text_box_opacity = app.text_box_opacity;
    prev.text_box_radius = app.text_box_radius;
    prev.text_box_pad = app.text_box_pad;
    prev.text_box_bg = app.text_box_bg;
    prev.text = app.text_buf.clone();
    Some(prev)
}

/// 将 Windows 输入法（微软拼音 / 搜狗 / 微信输入法等）的组字框与候选窗精准定位到当前文字光标正下方，
/// 彻底解决候选框跑去屏幕左上角的问题。
unsafe fn sync_ime_position(hwnd: HWND, app: &App) {
    #[repr(C)]
    struct CompositionForm {
        dw_style: u32,
        pt_current_pos: POINT,
        rc_area: RECT,
    }
    #[repr(C)]
    struct CandidateForm {
        dw_index: u32,
        dw_style: u32,
        pt_current_pos: POINT,
        rc_area: RECT,
    }
    #[repr(C)]
    struct LogFontW {
        lf_height: i32,
        lf_width: i32,
        lf_escapement: i32,
        lf_orientation: i32,
        lf_weight: i32,
        lf_italic: u8,
        lf_underline: u8,
        lf_strike_out: u8,
        lf_char_set: u8,
        lf_out_precision: u8,
        lf_clip_precision: u8,
        lf_quality: u8,
        lf_pitch_and_family: u8,
        lf_face_name: [u16; 32],
    }
    #[link(name = "imm32")]
    extern "system" {
        fn ImmGetContext(hwnd: HWND) -> isize;
        fn ImmSetCompositionWindow(himc: isize, lp_comp_form: *const CompositionForm) -> i32;
        fn ImmSetCandidateWindow(himc: isize, lp_candidate: *const CandidateForm) -> i32;
        fn ImmSetCompositionFontW(himc: isize, lplf: *const LogFontW) -> i32;
        fn ImmReleaseContext(hwnd: HWND, himc: isize) -> i32;
    }
    const CFS_POINT: u32 = 0x0002;
    const CFS_CANDIDATEPOS: u32 = 0x0040;
    const CFS_EXCLUDE: u32 = 0x0080;

    let Some(prev) = editing_text_preview_shape(app) else {
        return;
    };
    let himc = ImmGetContext(hwnd);
    if himc == 0 {
        return;
    }
    let pad = if prev.text_box {
        prev.text_box_pad.clamp(2, 24)
    } else {
        0
    };
    let out_pad = if prev.text_outline {
        prev.text_outline_width.clamp(1, 6)
    } else {
        0
    };
    let size = prev.width + 12;
    let (cx_off, cy_off, lh) = if app.text_buf.is_empty() {
        (0, 0, (size as f32 * 1.25).round() as i32)
    } else {
        annotate::measure_caret_offset_at(
            &prev.text,
            app.text_caret,
            size,
            prev.bold,
            prev.italic,
            &prev.font_name,
        )
    };
    let cx = (prev.a.0 + pad + out_pad + cx_off + 2).clamp(4, (app.width - 8).max(4));
    let cy = (prev.a.1 + pad + out_pad + cy_off).clamp(4, (app.height - 8).max(4));

    let comp = CompositionForm {
        dw_style: CFS_POINT,
        pt_current_pos: POINT { x: cx, y: cy },
        rc_area: RECT {
            left: cx,
            top: cy,
            right: cx + 2,
            bottom: cy + lh,
        },
    };
    ImmSetCompositionWindow(himc, &comp);

    let cand_pos = CandidateForm {
        dw_index: 0,
        dw_style: CFS_CANDIDATEPOS,
        pt_current_pos: POINT {
            x: cx,
            y: (cy + lh + 4).min(app.height - 4),
        },
        rc_area: RECT {
            left: cx,
            top: cy,
            right: cx + 4,
            bottom: cy + lh + 4,
        },
    };
    ImmSetCandidateWindow(himc, &cand_pos);

    let cand_excl = CandidateForm {
        dw_index: 0,
        dw_style: CFS_EXCLUDE,
        pt_current_pos: POINT { x: cx, y: cy },
        rc_area: RECT {
            left: cx,
            top: cy,
            right: cx + 4,
            bottom: cy + lh + 4,
        },
    };
    ImmSetCandidateWindow(himc, &cand_excl);

    let mut lf: LogFontW = zero();
    lf.lf_height = -size;
    lf.lf_weight = if prev.bold { 700 } else { 400 };
    lf.lf_italic = u8::from(prev.italic);
    lf.lf_char_set = 1; // DEFAULT_CHARSET
    for (i, u) in prev.font_name.encode_utf16().take(31).enumerate() {
        lf.lf_face_name[i] = u;
    }
    ImmSetCompositionFontW(himc, &lf);

    ImmReleaseContext(hwnd, himc);
}

fn commit_text(app: &mut App) {
    let Some(at) = app.text_at.take() else {
        return;
    };
    let text = app.text_buf.trim_end_matches([' ', '\t', '\r']).to_owned();
    app.text_buf.clear();
    app.text_caret = 0;

    // 正在改已有的文字：内容清空就等于删掉它，同时同步当前字体/粗细/斜体/描边/文本框/字号/颜色
    if let Some(index) = app.text_edit.take() {
        if index >= app.shapes.len() {
            return;
        }
        if text.trim().is_empty() {
            app.shapes.remove(index);
            app.renumber();
            app.selected = None;
        } else {
            let color = app.color();
            let width = app.width_px;
            let bold = app.text_bold;
            let italic = app.text_italic;
            let font_name = app.text_font_name();
            let outline = app.text_outline;
            let outline_w = app.text_outline_width;
            let outline_col = app.text_outline_color;
            let tbox = app.text_box;
            let tbox_op = app.text_box_opacity;
            let tbox_rad = app.text_box_radius;
            let tbox_pad = app.text_box_pad;
            let tbox_bg = app.text_box_bg;
            if let Some(shape) = app.shapes.get_mut(index) {
                shape.color = color;
                shape.width = width;
                shape.bold = bold;
                shape.italic = italic;
                shape.font_name = font_name;
                shape.text_outline = outline;
                shape.text_outline_width = outline_w;
                shape.text_outline_color = outline_col;
                shape.text_box = tbox;
                shape.text_box_opacity = tbox_op;
                shape.text_box_radius = tbox_rad;
                shape.text_box_pad = tbox_pad;
                shape.text_box_bg = tbox_bg;
                shape.text = text;
                shape.sync_text_bounds();
            }
        }
        app.redo.clear();
        return;
    }

    if text.trim().is_empty() {
        return;
    }
    let color = app.color();
    let width = app.width_px;
    let mut shape = Shape::new(Tool::Text, at, color, width);
    shape.bold = app.text_bold;
    shape.italic = app.text_italic;
    shape.font_name = app.text_font_name();
    shape.text_outline = app.text_outline;
    shape.text_outline_width = app.text_outline_width;
    shape.text_outline_color = app.text_outline_color;
    shape.text_box = app.text_box;
    shape.text_box_opacity = app.text_box_opacity;
    shape.text_box_radius = app.text_box_radius;
    shape.text_box_pad = app.text_box_pad;
    shape.text_box_bg = app.text_box_bg;
    shape.text = text;
    shape.sync_text_bounds();
    push_shape(app, shape);
    app.selected = Some(app.shapes.len() - 1);
}

fn apply_btn(app: &mut App, btn: Btn) {
    if std::env::var("CLIPPIN_BAR_DEBUG").is_ok() {
        log(&format!("apply_btn: {btn:?} tool={:?}", app.tool));
    }
    match btn {
        Btn::Tool(i) | Btn::PopTool(i) => {
            commit_text(app);
            let picked = Tool::ALL[i.min(Tool::ALL.len() - 1)];
            // 任何工具切换先清掉旧弹层与旧选中框，彻底杜绝上一个图形/二级栏干扰新绘制
            app.popup = None;
            app.selected = None;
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
                app.selected = None;
                app.popup = None;
                app.hint = Some(
                tr("在选区里点一下放下表情贴纸", "Click inside the selection to place sticker")
                    .to_owned(),
            );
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
                    app.selected = None;
                }
            } else {
                // 切换到新的分组菜单：旧弹层自动被替换，且参数行在弹层展开时隐藏
                app.popup = Some(group);
                match group {
                    Group::Shapes => {
                        app.selected = None;
                        if !matches!(app.tool, Tool::Rect | Tool::Ellipse | Tool::Spotlight) {
                            app.tool = Tool::Rect;
                        }
                    }
                    Group::Brushes => {
                        app.selected = None;
                        if !matches!(app.tool, Tool::Pen | Tool::Highlight) {
                            app.tool = Tool::Pen;
                        }
                    }
                    Group::Mosaic => {
                        app.selected = None;
                        app.tool = Tool::Mosaic;
                    }
                    Group::More | Group::Collect => {
                        // 点开「更多」菜单时切回移动态，关闭后不会意外残留上一个绘制工具的次级栏
                        app.tool = Tool::Move;
                        app.selected = None;
                    }
                    Group::Sticker => {
                        app.ensure_stickers();
                        app.tool = Tool::Sticker;
                        app.selected = None;
                        app.pending_sticker = None;
                    }
                    Group::ColorPalette
                    | Group::ShapeStyle
                    | Group::ArrowStyle
                    | Group::LineStyle
                    | Group::NumberStyle
                    | Group::TextFont
                    | Group::TextOutline
                    | Group::TextBox => {}
                }
            }
        }
        Btn::Slider
        | Btn::PickerSv
        | Btn::PickerHue
        | Btn::TextOutlineSlider
        | Btn::TextBoxOpacitySlider
        | Btn::TextBoxRadiusSlider
        | Btn::TextBoxPadSlider => {}
        Btn::TextOutlineToggle => {
            app.text_outline = !app.text_outline;
            sync_selected_text_style(app);
        }
        Btn::TextOutlineColor(i) => {
            if let Some(&rgb) = toolbar::TEXT_DECO_COLORS.get(i) {
                app.text_outline = true;
                app.text_outline_color = rgb;
                sync_selected_text_style(app);
            }
        }
        Btn::TextBoxToggle => {
            app.text_box = !app.text_box;
            sync_selected_text_style(app);
        }
        Btn::TextBoxColor(i) => {
            if let Some(&rgb) = toolbar::TEXT_DECO_COLORS.get(i) {
                app.text_box = true;
                app.text_box_bg = rgb;
                sync_selected_text_style(app);
            }
        }
        Btn::PopColor(i) | Btn::Opt(toolbar::Opt::Color(i)) => {
            app.color_index = i.min(PALETTE.len());
            app.popup = None;
            let col = app.color();
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    s.color = col;
                }
            }
        }
        Btn::PopExtColor(i) => {
            if let Some(&rgb) = EXTENDED_PALETTE.get(i) {
                app.custom = rgb;
                app.color_index = PALETTE.len();
                if let Some(idx) = app.selected {
                    if let Some(s) = app.shapes.get_mut(idx) {
                        s.color = rgb;
                    }
                }
            }
            app.popup = None;
        }
        Btn::Opt(toolbar::Opt::ColorPalette) => {
            if app.popup == Some(Group::ColorPalette) {
                app.popup = None;
                app.picker_hex_edit = None;
            } else {
                let cur = app.color();
                app.picker_orig = (app.color_index, app.custom);
                app.picker_hsv = color_picker::rgb_to_hsv(cur);
                app.picker_hex_edit = None;
                app.popup = Some(Group::ColorPalette);
            }
        }
        Btn::PickerEyedropper => {
            app.popup = None;
            app.picker_hex_edit = None;
            app.tool = Tool::Picker;
            app.hint = Some(
                tr(
                    "点击屏幕任意位置吸取颜色（按 C 复制色值）",
                    "Click anywhere to pick color (press C to copy)",
                )
                .to_owned(),
            );
        }
        Btn::PickerFmt => {
            commit_picker_hex(app);
            app.picker_hex_mode_rgb = !app.picker_hex_mode_rgb;
        }
        Btn::PickerHex => {
            if app.picker_hex_edit.is_some() {
                commit_picker_hex(app);
            } else {
                let cur = color_picker::hsv_to_rgb(
                    app.picker_hsv.0,
                    app.picker_hsv.1,
                    app.picker_hsv.2,
                );
                let init = if app.picker_hex_mode_rgb {
                    format!("{},{},{}", cur[0], cur[1], cur[2])
                } else {
                    format!("#{:02x}{:02x}{:02x}", cur[0], cur[1], cur[2])
                };
                app.picker_hex_edit = Some(init);
            }
        }
        Btn::PickerOk => {
            commit_picker_hex(app);
            let rgb = color_picker::hsv_to_rgb(app.picker_hsv.0, app.picker_hsv.1, app.picker_hsv.2);
            app.custom = rgb;
            app.color_index = PALETTE.len();
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    s.color = rgb;
                }
            }
            app.popup = None;
        }
        Btn::PickerCancel => {
            app.picker_hex_edit = None;
            app.color_index = app.picker_orig.0;
            app.custom = app.picker_orig.1;
            let col = app.color();
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    s.color = col;
                }
            }
            app.popup = None;
        }
        Btn::Opt(toolbar::Opt::ShapeStyleDrop) => {
            app.popup = if app.popup == Some(Group::ShapeStyle) {
                None
            } else {
                Some(Group::ShapeStyle)
            };
        }
        Btn::Opt(toolbar::Opt::ArrowStyleDrop) => {
            app.popup = if app.popup == Some(Group::ArrowStyle) {
                None
            } else {
                Some(Group::ArrowStyle)
            };
        }
        Btn::Opt(toolbar::Opt::LineStyleDrop) => {
            app.popup = if app.popup == Some(Group::LineStyle) {
                None
            } else {
                Some(Group::LineStyle)
            };
        }
        Btn::Opt(toolbar::Opt::NumberStyleDrop) => {
            app.popup = if app.popup == Some(Group::NumberStyle) {
                None
            } else {
                Some(Group::NumberStyle)
            };
        }
        Btn::Opt(toolbar::Opt::ShapeHollow) => {
            app.shape_filled = false;
            app.rect_rounded = false;
            app.popup = None;
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    s.filled = false;
                    s.rounded = false;
                }
            }
        }
        Btn::Opt(toolbar::Opt::ShapeHollowRound) => {
            app.shape_filled = false;
            app.rect_rounded = true;
            app.popup = None;
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    s.filled = false;
                    s.rounded = true;
                }
            }
        }
        Btn::Opt(toolbar::Opt::ShapeFilled) => {
            app.shape_filled = true;
            app.rect_rounded = false;
            app.popup = None;
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    s.filled = true;
                    s.rounded = false;
                }
            }
        }
        Btn::Opt(toolbar::Opt::ShapeFilledRound) => {
            app.shape_filled = true;
            app.rect_rounded = true;
            app.popup = None;
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    s.filled = true;
                    s.rounded = true;
                }
            }
        }
        Btn::Opt(toolbar::Opt::LineSolid) => {
            app.line_style = LineStyle::Solid;
            app.popup = None;
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    s.line_style = LineStyle::Solid;
                }
            }
        }
        Btn::Opt(toolbar::Opt::LineDashed) => {
            app.line_style = LineStyle::Dashed;
            app.popup = None;
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    s.line_style = LineStyle::Dashed;
                }
            }
        }
        Btn::Opt(toolbar::Opt::LineDotted) => {
            app.line_style = LineStyle::Dotted;
            app.popup = None;
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    s.line_style = LineStyle::Dotted;
                }
            }
        }
        Btn::Opt(toolbar::Opt::ArrowKind(st)) => {
            app.arrow_style = st;
            app.popup = None;
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    s.arrow_style = st;
                }
            }
        }
        Btn::Opt(toolbar::Opt::NumberSeqDec) => {
            app.next_number = app.next_number.saturating_sub(1).max(1);
            app.hint = Some(if is_en() {
                format!("Next number: {}", app.next_number)
            } else {
                format!("下一个序号：{}", app.next_number)
            });
        }
        Btn::Opt(toolbar::Opt::NumberSeqInc) => {
            app.next_number = (app.next_number + 1).min(999);
            app.hint = Some(if is_en() {
                format!("Next number: {}", app.next_number)
            } else {
                format!("下一个序号：{}", app.next_number)
            });
        }
        Btn::Opt(toolbar::Opt::NumberSeqVal) => {
            if app.number_seq_edit.is_some() {
                commit_number_seq_edit(app);
            } else {
                app.number_seq_edit = Some(app.next_number.to_string());
                app.hint = Some(
                tr(
                    "输入起始序号数字后按 Enter 确认",
                    "Type starting number and press Enter",
                )
                .to_owned(),
            );
            }
        }
        Btn::Opt(toolbar::Opt::TextOutlineDrop) => {
            if app.popup == Some(Group::TextOutline) {
                app.popup = None;
            } else {
                app.text_outline = true;
                sync_selected_text_style(app);
                app.popup = Some(Group::TextOutline);
            }
        }
        Btn::Opt(toolbar::Opt::TextBoxDrop) => {
            if app.popup == Some(Group::TextBox) {
                app.popup = None;
            } else {
                app.text_box = true;
                sync_selected_text_style(app);
                app.popup = Some(Group::TextBox);
            }
        }
        Btn::Opt(toolbar::Opt::TextFont) => {
            app.popup = if app.popup == Some(Group::TextFont) {
                None
            } else {
                Some(Group::TextFont)
            };
        }
        Btn::PopFont(idx) => {
            let list = app.config.shot_font_list();
            if !list.is_empty() {
                app.text_font_idx = idx.min(list.len() - 1);
                sync_selected_text_style(app);
            }
            app.popup = None;
        }
        Btn::Opt(toolbar::Opt::TextBold) => {
            app.text_bold = !app.text_bold;
            app.popup = None;
            sync_selected_text_style(app);
        }
        Btn::Opt(toolbar::Opt::TextItalic) => {
            app.text_italic = !app.text_italic;
            app.popup = None;
            sync_selected_text_style(app);
        }
        Btn::Opt(toolbar::Opt::NumberSolid) => {
            app.number_hollow = false;
            app.popup = None;
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    if s.tool == Tool::Number {
                        s.hollow_number = false;
                    }
                }
            }
        }
        Btn::Opt(toolbar::Opt::NumberHollow) => {
            app.number_hollow = true;
            app.popup = None;
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    if s.tool == Tool::Number {
                        s.hollow_number = true;
                    }
                }
            }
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
                app.hint = Some(
                tr(
                    "直接输入数字并按 Enter 确认，Esc 取消",
                    "Type a number and press Enter (Esc to cancel)",
                )
                .to_owned(),
            );
            }
        }
        Btn::Opt(toolbar::Opt::Dec) => {
            app.width_px = (app.width_px - 1).max(1);
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    s.width = app.width_px;
                    if s.tool == Tool::Text {
                        s.sync_text_bounds();
                    }
                }
            }
        }
        Btn::Opt(toolbar::Opt::Inc) => {
            app.width_px = (app.width_px + 1).min(36);
            if let Some(idx) = app.selected {
                if let Some(s) = app.shapes.get_mut(idx) {
                    s.width = app.width_px;
                    if s.tool == Tool::Text {
                        s.sync_text_bounds();
                    }
                }
            }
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
                        Some(Ok(_)) => {
                            app.hint = Some(tr("已收藏到表情包", "Saved to Emoji Pack").to_owned())
                        }
                        Some(Err(err)) => {
                            app.hint = Some(format!("{}: {err}", tr("收藏失败", "Save failed")))
                        }
                        None => {
                            app.hint = Some(
                                tr("收藏失败: 合成图片出错", "Save failed: image composition error")
                                    .to_owned(),
                            )
                        }
                    }
                }
                Err(err) => app.hint = Some(format!("{}: {err}", tr("收藏失败", "Save failed"))),
            }
        }
        Btn::CollectFolder => {
            commit_text(app);
            app.popup = None;
            app.tool = Tool::Move;
            // 快速保存：不弹对话框，按配置的收藏夹目录直接落一张原图
            match compose(app) {
                Ok(frame) => match save_to_collect_dir(app, &frame) {
                    Ok(path) => {
                        app.hint = Some(format!(
                            "{}{}",
                            tr("已存入收藏夹：", "Saved to Favorites: "),
                            path.display()
                        ))
                    }
                    Err(err) => app.hint = Some(format!("{}: {err}", tr("保存失败", "Save failed"))),
                },
                Err(err) => app.hint = Some(format!("{}: {err}", tr("保存失败", "Save failed"))),
            }
        }
        Btn::Scroll => {
            commit_text(app);
            app.popup = None;
            app.tool = Tool::Move;
            let hwnd = OVERLAY_HWND.load(Ordering::SeqCst) as HWND;
            if app.phase == Phase::Scrolling {
                request_finish_scroll(hwnd);
            } else {
                let _ = request_start_scroll(app, hwnd);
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

/// 校验选区并异步投递 `WM_START_SCROLL`：严禁在持有 `APP` 锁期间调用 `ShowWindow`/`UpdateWindow`，
/// 否则 `UpdateWindow` 同步派发 `WM_PAINT` 再次争抢同一非重入互斥锁会瞬间卡死主线程。
fn request_start_scroll(app: &mut App, hwnd: HWND) -> bool {
    let Some((x0, y0, x1, y1)) = app.sel else {
        return false;
    };
    if x1 - x0 < 24 || y1 - y0 < 24 {
        app.hint = Some(
            tr("选区太小，无法进行长截图", "Selection too small for scroll capture").to_owned(),
        );
        return false;
    }
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, WM_START_SCROLL, 0, 0);
        }
    }
    true
}

/// 异步投递 `WM_FINISH_SCROLL`，确保在释放 `APP` 锁后安全恢复窗口样式与同步重绘。
fn request_finish_scroll(hwnd: HWND) {
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, WM_FINISH_SCROLL, 0, 0);
        }
    }
}

/// 进入滚动模式（必须在未持有 `APP` 锁时由消息循环调用）：
/// 全屏色键透明（绝不黑屏），仅保留捕获框蓝边 + 侧边实时预览 + 提示胶囊，
/// 并启动 60ms 连续帧拼接轮询（兼容滚轮/触控板/PageDown/拖滚动条与 Enter/Esc 结束）。
fn exec_start_scroll(hwnd: HWND) {
    let setup = {
        let Some(holder) = APP.get() else {
            return;
        };
        let Ok(mut app) = holder.lock() else {
            return;
        };
        if app.phase == Phase::Scrolling {
            return;
        }
        let Some(rect) = app.sel else {
            return;
        };
        let (x0, y0, x1, y1) = rect;
        if x1 - x0 < 24 || y1 - y0 < 24 {
            app.hint = Some(
                tr("选区太小，无法进行长截图", "Selection too small for scroll capture")
                    .to_owned(),
            );
            return;
        }
        // 目标窗口应按「选区中心」查找（而不是工具栏按钮光标位置），确保把焦点交给真正要滚的窗口
        let center_pt = POINT {
            x: (x0 + x1) / 2 + app.origin.0,
            y: (y0 + y1) / 2 + app.origin.1,
        };
        let origin = app.origin;

        app.scroll = Some(Scroll {
            rect,
            first: None,
            buf: None,
            axis: 0,
            used: y1 - y0,
            cap: 0,
            last: None,
            trimmed: false,
            footer_px: 0,
            pending_probe: None,
            stable_ticks: 0,
            started_at: std::time::Instant::now(),
            steps: 0,
            missed_ticks: 0,
        });
        app.scroll_result = None;
        app.scroll_view = None;
        app.phase = Phase::Scrolling;
        app.shapes.clear();
        app.redo.clear();
        app.selected = None;
        app.shape_drag = None;
        app.text_edit = None;
        app.dragging = false;
        app.hint = None;
        Some((center_pt, origin))
    };

    let Some((center_pt, origin)) = setup else {
        return;
    };

    // 此时 APP 锁已彻底释放，所有可能同步触发 WM_PAINT/WM_NCHITTEST/WM_SETCURSOR 的 Win32 调用均 100% 安全
    SCROLL_ON.store(true, Ordering::SeqCst);
    unsafe {
        ReleaseCapture();
        let target = top_window_at_point(hwnd, center_pt, origin).map(|h| h.hwnd);
        // 先隐藏再切换分层色键风格，彻底杜绝进入长截图瞬间闪屏
        ShowWindow(hwnd, SW_HIDE);
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        SetWindowLongW(
            hwnd,
            GWL_EXSTYLE,
            ex | (WS_EX_LAYERED as i32) | (WS_EX_TRANSPARENT as i32),
        );
        SetLayeredWindowAttributes(hwnd, SCROLL_COLORKEY_REF, 0, LWA_COLORKEY);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        // 用 SW_SHOWNA 展示且立刻同步重绘，不抢目标窗口焦点
        ShowWindow(hwnd, SW_SHOWNA);
        InvalidateRect(hwnd, std::ptr::null(), 0);
        UpdateWindow(hwnd);
        if let Some(t) = target {
            bring_target(t);
        }
        SetTimer(hwnd, TIMER_SCROLL_POLL, 60, None);
    }
}

/// 把前台焦点交给另一个窗口，使滚动操作无需先点一下就能直接生效。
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

/// 60ms 连续无阻塞轮询：不强制要求整帧零字节变化（免疫闪烁光标/平滑动画），
/// 只要内容发生真实滚动位移（>= 12px 立即拼，小步位移等 1 帧落稳再拼）便实时无缝拼接。
fn poll_scroll_frame(app: &mut App) -> bool {
    let origin = app.origin;
    let rect = match app.scroll.as_ref() {
        Some(s) => s.rect,
        None => return false,
    };
    let Some(probe) = (unsafe { grab_region(rect, origin) }) else {
        return false;
    };
    let Some(sc) = app.scroll.as_mut() else {
        return false;
    };
    // 首拍：初始化首帧与参照帧
    if sc.first.is_none() {
        let copy = Dib::new(probe.width, probe.height).ok();
        if let Some(c) = &copy {
            unsafe {
                BitBlt(
                    c.dc,
                    0,
                    0,
                    probe.width as i32,
                    probe.height as i32,
                    probe.dc,
                    0,
                    0,
                    SRCCOPY,
                );
            }
        }
        sc.used = probe.height as i32;
        sc.first = copy;
        sc.last = Some(probe);
        return true;
    }

    let fw = probe.width as usize;
    let fh = probe.height as usize;
    let diff = sc
        .last
        .as_ref()
        .map(|l| scroll::frame_diff_ratio(l.bits(), probe.bits(), fw, fh, probe.stride))
        .unwrap_or(0.0);
    if diff < 0.0012 {
        sc.pending_probe = None;
        sc.stable_ticks = 0;
        sc.missed_ticks = 0;
        return false;
    }

    // 检查 probe 相对上一个等待帧是否趋于稳定（用于小于 12px 的细微滚幅）
    let settled = sc
        .pending_probe
        .as_ref()
        .is_some_and(|p| scroll::frame_diff_ratio(p.bits(), probe.bits(), fw, fh, probe.stride) < 0.0012);
    if settled {
        sc.stable_ticks = sc.stable_ticks.saturating_add(1);
    } else {
        sc.stable_ticks = 0;
    }
    let allow_small = sc.stable_ticks >= 1;

    match scroll_stitch_frame(app, probe, allow_small) {
        StitchResult::Appended => true,
        StitchResult::Defer(frame) => {
            if let Some(sc) = app.scroll.as_mut() {
                sc.pending_probe = Some(frame);
            }
            false
        }
        StitchResult::NoMatch(frame) => {
            if let Some(sc) = app.scroll.as_mut() {
                sc.pending_probe = frame;
                sc.missed_ticks = sc.missed_ticks.saturating_add(1);
                return sc.missed_ticks == 10;
            }
            false
        }
    }
}

enum StitchResult {
    Appended,
    Defer(Dib),
    NoMatch(Option<Dib>),
}

/// 用活跃行加权 SAD 模板匹配把新帧无缝拼进长图缓冲（自动跳过粘性顶栏与底栏）。
fn scroll_stitch_frame(app: &mut App, fresh: Dib, allow_small: bool) -> StitchResult {
    let Some(sc) = app.scroll.as_mut() else {
        return StitchResult::NoMatch(Some(fresh));
    };
    let fw = fresh.width as i32;
    let fh = fresh.height as i32;
    let stride = fresh.stride;
    let Some(prev) = sc.last.as_ref() else {
        sc.last = Some(fresh);
        return StitchResult::NoMatch(None);
    };

    let header = scroll::leading_equal_rows(prev.bits(), fresh.bits(), fw as usize, fh as usize, stride);
    let footer = scroll::trailing_equal_rows(prev.bits(), fresh.bits(), fw as usize, fh as usize, stride);
    let right = scroll::trailing_equal_cols(prev.bits(), fresh.bits(), fw as usize, fh as usize, stride);

    let (axis, shift) = if sc.axis == 0 {
        let dy = scroll::find_vertical_shift(
            prev.bits(),
            fresh.bits(),
            fw as usize,
            fh as usize,
            stride,
            header,
            footer,
        );
        let dx = if dy == 0 {
            scroll::find_horizontal_shift(
                prev.bits(),
                fresh.bits(),
                fw as usize,
                fh as usize,
                stride,
                right,
            )
        } else {
            0
        };
        scroll_dbg(format!(
            "probe dy={dy} dx={dx} hdr={header} ftr={footer} right={right}"
        ));
        if dy == 0 && dx == 0 {
            return StitchResult::NoMatch(Some(fresh));
        }
        if dx > dy {
            (2u8, dx)
        } else {
            (1u8, dy)
        }
    } else if sc.axis == 1 {
        let dy = scroll::find_vertical_shift(
            prev.bits(),
            fresh.bits(),
            fw as usize,
            fh as usize,
            stride,
            header,
            footer,
        );
        (1u8, dy)
    } else {
        let dx = scroll::find_horizontal_shift(
            prev.bits(),
            fresh.bits(),
            fw as usize,
            fh as usize,
            stride,
            right,
        );
        (2u8, dx)
    };

    if shift == 0 {
        return StitchResult::NoMatch(Some(fresh));
    }
    if shift < 12 && !allow_small {
        return StitchResult::Defer(fresh);
    }

    // 首次确认有效滚动时分配拼接缓冲并铺入首帧
    if sc.axis == 0 {
        let (cap, buf) = if axis == 1 {
            let cap = scroll::scroll_capacity(fw as u32, fh as u32);
            match Dib::new(fw as u32, cap as u32) {
                Ok(b) => (cap, b),
                Err(_) => return StitchResult::NoMatch(Some(fresh)),
            }
        } else {
            let cap = scroll::scroll_capacity(fh as u32, fw as u32);
            match Dib::new(cap as u32, fh as u32) {
                Ok(b) => (cap, b),
                Err(_) => return StitchResult::NoMatch(Some(fresh)),
            }
        };
        if let Some(first) = sc.first.as_ref() {
            unsafe {
                BitBlt(buf.dc, 0, 0, fw, fh, first.dc, 0, 0, SRCCOPY);
            }
        }
        sc.axis = axis;
        sc.cap = cap;
        sc.buf = Some(buf);
        sc.used = if axis == 1 { fh } else { fw };
    }

    let cap = sc.cap;
    let Some(buf) = sc.buf.as_ref() else {
        return StitchResult::NoMatch(Some(fresh));
    };

    let mut appended = false;
    if sc.axis == 1 {
        scroll_dbg(format!(
            "v fh={fh} used={} hdr={header} ftr={footer} shift={shift}",
            sc.used
        ));
        let eff_footer = if sc.trimmed {
            sc.footer_px.min(footer as i32)
        } else {
            footer as i32
        };
        if !sc.trimmed && eff_footer > 0 {
            sc.used = (sc.used - eff_footer).max(1);
            sc.footer_px = eff_footer;
            sc.trimmed = true;
        }
        let content_h = (fh - sc.footer_px).max(1);
        let new_rows = (shift as i32).min(content_h);
        let src_y = (content_h - new_rows).max(0);
        let append = new_rows.min(cap - sc.used);
        if append > 0 {
            unsafe {
                BitBlt(
                    buf.dc,
                    0,
                    sc.used,
                    fw,
                    append,
                    fresh.dc,
                    0,
                    src_y,
                    SRCCOPY,
                );
            }
            sc.used += append;
            sc.steps += 1;
            appended = true;
        }
    } else {
        scroll_dbg(format!(
            "h fw={fw} used={} right={right} shift={shift}",
            sc.used
        ));
        let eff_right = if sc.trimmed {
            sc.footer_px.min(right as i32)
        } else {
            right as i32
        };
        if !sc.trimmed && eff_right > 0 {
            sc.used = (sc.used - eff_right).max(1);
            sc.footer_px = eff_right;
            sc.trimmed = true;
        }
        let content_w = (fw - sc.footer_px).max(1);
        let new_cols = (shift as i32).min(content_w);
        let src_x = (content_w - new_cols).max(0);
        let append = new_cols.min(cap - sc.used);
        if append > 0 {
            unsafe {
                BitBlt(
                    buf.dc,
                    sc.used,
                    0,
                    append,
                    fh,
                    fresh.dc,
                    src_x,
                    0,
                    SRCCOPY,
                );
            }
            sc.used += append;
            sc.steps += 1;
            appended = true;
        }
    }
    sc.last = Some(fresh);
    sc.pending_probe = None;
    sc.stable_ticks = 0;
    sc.missed_ticks = 0;
    if appended {
        StitchResult::Appended
    } else {
        StitchResult::NoMatch(None)
    }
}

/// 结束滚动（必须在未持有 `APP` 锁时调用）：
/// 先隐藏再剥离分层色键（彻底杜绝闪红/闪黑），拼回唯一底栏并进入剪裁标注态。
fn exec_finish_scroll(hwnd: HWND) {
    // 幂等守卫：若早已退出滚动态，避免重复触发窗口显隐闪烁
    let active = APP
        .get()
        .and_then(|h| h.lock().ok())
        .is_some_and(|a| a.phase == Phase::Scrolling || a.scroll.is_some());
    if !active {
        SCROLL_ON.store(false, Ordering::SeqCst);
        unsafe {
            KillTimer(hwnd, TIMER_SCROLL_POLL);
        }
        return;
    }

    // 阶段 1（无锁）：停定时器并隐藏窗口剥离分层色键
    SCROLL_ON.store(false, Ordering::SeqCst);
    unsafe {
        KillTimer(hwnd, TIMER_SCROLL_POLL);
        // 关键：必须先隐藏窗口再去掉 WS_EX_LAYERED，否则 DWM 会把尚未重绘的色键底色整屏闪出来！
        ShowWindow(hwnd, SW_HIDE);
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        SetWindowLongW(
            hwnd,
            GWL_EXSTYLE,
            ex & !(WS_EX_LAYERED as i32) & !(WS_EX_TRANSPARENT as i32),
        );
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }

    // 阶段 2（持锁仅更新内存数据，严禁在此块内调用任何同步 Win32 窗口 API）
    if let Some(holder) = APP.get() {
        if let Ok(mut app) = holder.lock() {
            let Some(scroll) = app.scroll.take() else {
                app.phase = Phase::Annotating;
                app.scroll_finished_at = Some(std::time::Instant::now());
                app.hint = Some(tr("已退出滚动模式", "Exited scroll capture").to_owned());
                drop(app);
                unsafe {
                    ShowWindow(hwnd, SW_SHOW);
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                    UpdateWindow(hwnd);
                    force_foreground(hwnd);
                    SetFocus(hwnd);
                }
                return;
            };
            let final_dib = if let Some(buf) = scroll.buf.as_ref() {
                let footer = scroll.footer_px.max(0);
                let total_used = (scroll.used.max(1) + footer).min(scroll.cap.max(scroll.used));
                let (out_w, out_h) = if scroll.axis == 2 {
                    (total_used as u32, buf.height)
                } else {
                    (buf.width, total_used as u32)
                };
                if let Ok(cropped) = Dib::new(out_w, out_h) {
                    unsafe {
                        if scroll.axis == 2 {
                            BitBlt(
                                cropped.dc,
                                0,
                                0,
                                scroll.used,
                                buf.height as i32,
                                buf.dc,
                                0,
                                0,
                                SRCCOPY,
                            );
                            if footer > 0 {
                                if let Some(last) = scroll.last.as_ref() {
                                    let sx = (last.width as i32 - footer).max(0);
                                    BitBlt(
                                        cropped.dc,
                                        scroll.used,
                                        0,
                                        footer.min(out_w as i32 - scroll.used),
                                        buf.height as i32,
                                        last.dc,
                                        sx,
                                        0,
                                        SRCCOPY,
                                    );
                                }
                            }
                        } else {
                            BitBlt(
                                cropped.dc,
                                0,
                                0,
                                buf.width as i32,
                                scroll.used,
                                buf.dc,
                                0,
                                0,
                                SRCCOPY,
                            );
                            if footer > 0 {
                                if let Some(last) = scroll.last.as_ref() {
                                    let sy = (last.height as i32 - footer).max(0);
                                    BitBlt(
                                        cropped.dc,
                                        0,
                                        scroll.used,
                                        buf.width as i32,
                                        footer.min(out_h as i32 - scroll.used),
                                        last.dc,
                                        0,
                                        sy,
                                        SRCCOPY,
                                    );
                                }
                            }
                        }
                    }
                    Some(cropped)
                } else {
                    scroll.first
                }
            } else {
                scroll.first
            };

            if let Some(img) = final_dib {
                let center = (
                    (scroll.rect.0 + scroll.rect.2) / 2,
                    (scroll.rect.1 + scroll.rect.3) / 2,
                );
                let mon = current_monitor_rect(&app, center);
                let (view, _scale) = scroll::compute_scroll_view(img.width, img.height, mon);
                let (rw, rh) = (img.width, img.height);
                app.scroll_view = Some(view);
                app.sel = Some(view);
                app.scroll_result = Some(img);
                app.phase = Phase::Annotating;
                app.tool = Tool::Move;
                app.toolbar_visible = true;
                app.bar_offset = (0, 0);
                app.hint = Some(if is_en() {
                    format!(
                        "Scroll capture ready ({rw} × {rh} px): drag handles to crop, then annotate/copy/save/pin"
                    )
                } else {
                    format!(
                        "长截图已生成（{rw} × {rh} px）：拖动蓝框 8 个控制点可自由剪裁，支持标注后复制/保存/贴图"
                    )
                });
            } else {
                app.phase = Phase::Annotating;
                app.hint = Some(tr("已退出滚动模式", "Exited scroll capture").to_owned());
            }
            app.scroll_finished_at = Some(std::time::Instant::now());
        }
    }

    // 阶段 3（无锁）：同步把最新标注界面画到窗口再显示并取回焦点，零闪屏且零死锁
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        InvalidateRect(hwnd, std::ptr::null(), 0);
        UpdateWindow(hwnd);
        force_foreground(hwnd);
        SetFocus(hwnd);
    }
}

/// 将预览坐标系下的标注等比映射到全分辨率长截图坐标，供最终烧录导出。
fn scale_shape_to_full_res(
    shape: &Shape,
    view: (i32, i32, i32, i32),
    img_w: u32,
    img_h: u32,
) -> Shape {
    let vw = (view.2 - view.0).max(1) as f32;
    let vh = (view.3 - view.1).max(1) as f32;
    let sx = img_w.max(1) as f32 / vw;
    let sy = img_h.max(1) as f32 / vh;
    let s_avg = (sx + sy) * 0.5;
    let map_pt = |p: (i32, i32)| {
        (
            ((p.0 - view.0) as f32 * sx).round() as i32,
            ((p.1 - view.1) as f32 * sy).round() as i32,
        )
    };
    let mut out = shape.clone();
    out.a = map_pt(shape.a);
    out.b = map_pt(shape.b);
    out.points = shape.points.iter().map(|&p| map_pt(p)).collect();
    out.width = ((shape.width as f32 * s_avg).round() as i32).clamp(1, 72);
    out
}

/// 把底图裁出来、把标注烧上去（长截图模式下按预览剪裁框映射回全分辨率像素导出）。
fn compose(app: &App) -> Result<Frame> {
    let sel = app.sel.context("还没有选区")?;
    if let (Some(result), Some(view)) = (&app.scroll_result, app.scroll_view) {
        let (sx0, sy0, sx1, sy1) =
            scroll::map_crop_to_full_res(sel, view, result.width, result.height);
        let w = (sx1 - sx0).max(1) as u32;
        let h = (sy1 - sy0).max(1) as u32;
        let out = Dib::new(w, h)?;
        let scaled_shapes: Vec<Shape> = app
            .shapes
            .iter()
            .map(|s| scale_shape_to_full_res(s, view, result.width, result.height))
            .collect();
        let scaled_draft = app
            .draft
            .as_ref()
            .map(|s| scale_shape_to_full_res(s, view, result.width, result.height));
        unsafe {
            BitBlt(out.dc, 0, 0, w as i32, h as i32, result.dc, sx0, sy0, SRCCOPY);
            let sample = |px: i32, py: i32| {
                result.pixel(
                    px.clamp(0, result.width as i32 - 1),
                    py.clamp(0, result.height as i32 - 1),
                )
            };
            annotate::draw_spotlights(
                out.dc,
                (sx0, sy0, sx1, sy1),
                (sx0, sy0),
                &scaled_shapes,
                scaled_draft.as_ref(),
            );
            for shape in &scaled_shapes {
                shape.draw(out.dc, (sx0, sy0), &sample);
            }
            if let Some(draft) = scaled_draft.as_ref() {
                draft.draw(out.dc, (sx0, sy0), &sample);
            }
        }
        return Ok(out.to_frame(app.origin.0 + sel.0, app.origin.1 + sel.1));
    }

    let (x0, y0, x1, y1) = sel;
    let i = (x1 - x0).max(1) as u32;
    let h = (y1 - y0).max(1) as u32;
    let out = Dib::new(i, h)?;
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
            set_overlay_hint(&format!("{}: {err}", tr("打开识别窗口失败", "Failed to open OCR")));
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
                set_overlay_hint(tr("已取消保存，继续编辑", "Save cancelled; continue editing"));
                return;
            }
            Err(err) => {
                unsafe {
                    ShowWindow(hwnd, SW_SHOW);
                    SetForegroundWindow(hwnd);
                }
                set_overlay_hint(&format!("{}: {err}", tr("保存失败", "Save failed")));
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
                    set_overlay_hint(&if is_en() {
                        format!("Save failed (retried {attempts}x): {err}")
                    } else {
                        format!("保存失败（已重试 {attempts} 次）: {err}")
                    });
                    unsafe {
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                    return;
                } else {
                    errors.push(format!("{}: {err}", tr("自动保存失败", "Auto-save failed")));
                }
            }
        }
    }
    if plan.requires_save_success && saved.is_none() {
        set_overlay_hint(tr("保存未完成，保持在编辑状态", "Save incomplete; staying in editor"));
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
                (tr("已复制，未入历史", "Copied (not saved to history)"), reason.clone())
            } else if let Some(path) = &saved {
                (
                    tr("截图已保存，未入历史", "Saved (not added to history)"),
                    format!("{path}\n{reason}"),
                )
            } else {
                (tr("截图完成，未入历史", "Captured (not added to history)"), reason.clone())
            }
        } else if let Some(path) = &saved {
            (tr("截图已保存", "Screenshot Saved"), path.clone())
        } else if copy_path {
            (
                tr("路径已复制", "Path Copied"),
                tr("文件路径已在剪贴板", "File path copied to clipboard").to_owned(),
            )
        } else if copied_image {
            (
                tr("截图已复制", "Screenshot Copied"),
                format!("{} × {}", frame.width, frame.height),
            )
        } else {
            (
                tr("截图完成", "Screenshot Done"),
                format!("{} × {}", frame.width, frame.height),
            )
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

    // 滚动模式：整屏使用色键完全透明（桌面完全正常可见、绝不黑屏），
    // 仅在捕获框外沿绘制亮蓝框 + 侧边实时拼接长图预览卡片 + 不透明深色状态胶囊
    if app.phase == Phase::Scrolling {
        fill_rect(hdc, (0, 0, w, h), SCROLL_COLORKEY_RGB);
        let scroll_meta = app.scroll.as_ref().map(|sc| {
            let (x0, y0, x1, y1) = sc.rect;
            // 紧贴选区外沿画 3px 亮蓝指示框（在捕获框外，不被抓进长图）
            outline(hdc, (x0 - 3, y0 - 3, x1 + 3, y1 + 3), [0x26, 0x7A, 0xFF], 3);
            let total_w = if sc.axis == 2 {
                sc.used + sc.footer_px
            } else {
                x1 - x0
            };
            let total_h = if sc.axis == 2 {
                y1 - y0
            } else {
                sc.used + sc.footer_px
            };
            (sc.rect, sc.axis, sc.used, total_w, total_h, sc.steps, sc.missed_ticks)
        });
        if let Some(((x0, y0, x1, y1), axis, used, total_w, total_h, steps, missed)) = scroll_meta {
            // 侧边实时长截图预览卡片（右侧空间够放右侧，否则放左侧）
            let right_space = w - x1 - 24;
            let left_space = x0 - 24;
            let pv_w = 180.min(right_space.max(left_space));
            if pv_w >= 110 {
                let pv_x = if right_space >= left_space {
                    x1 + 12
                } else {
                    (x0 - 12 - pv_w).max(8)
                };
                let pv_y = y0.clamp(12, (h - 240).max(12));
                let pv_max_h = (h - pv_y - 24).clamp(160, 560);
                let header_h = 26;
                fill_rect(
                    hdc,
                    (pv_x, pv_y, pv_x + pv_w, pv_y + pv_max_h),
                    [0x1E, 0x24, 0x2E],
                );
                outline(
                    hdc,
                    (pv_x, pv_y, pv_x + pv_w, pv_y + pv_max_h),
                    [0x3B, 0x48, 0x5C],
                    1,
                );
                let title = format!("{} · {total_w}×{total_h}", tr("长图预览", "Scroll Preview"));
                glass::caption(
                    hdc,
                    (pv_x + 4, pv_y + 2, pv_x + pv_w - 4, pv_y + header_h),
                    &title,
                    11,
                    [226, 232, 240],
                );
                if let Some(sc) = app.scroll.as_ref() {
                    let (src_dc, sw, sh) = if let Some(buf) = sc.buf.as_ref() {
                        if axis == 2 {
                            (buf.dc, used.max(1), buf.height as i32)
                        } else {
                            (buf.dc, buf.width as i32, used.max(1))
                        }
                    } else if let Some(first) = sc.first.as_ref() {
                        (first.dc, first.width as i32, first.height as i32)
                    } else {
                        (std::ptr::null_mut(), 0, 0)
                    };
                    if !src_dc.is_null() && sw > 0 && sh > 0 {
                        let inner_w = (pv_w - 12).max(16) as f32;
                        let inner_h = (pv_max_h - header_h - 10).max(16) as f32;
                        let s = (inner_w / sw as f32).min(inner_h / sh as f32).min(1.0);
                        let dw = ((sw as f32 * s).round() as i32).max(1);
                        let dh = ((sh as f32 * s).round() as i32).max(1);
                        let dx = pv_x + (pv_w - dw) / 2;
                        let dy = pv_y + header_h + 4;
                        SetStretchBltMode(hdc, HALFTONE);
                        StretchBlt(hdc, dx, dy, dw, dh, src_dc, 0, 0, sw, sh, SRCCOPY);
                        outline(hdc, (dx - 1, dy - 1, dx + dw + 1, dy + dh + 1), [0x58, 0x67, 0x7E], 1);
                    }
                }
            }

            // 不透明深色底部状态胶囊（无色键彩边）
            let tip = if missed >= 10 {
                if is_en() {
                    format!("Scrolling too fast — slow down slightly · {total_w}×{total_h} px · Enter Finish · Esc Exit")
                } else {
                    format!("滚动过快未能对齐，请稍回滚或放慢速度 · 当前 {total_w}×{total_h} px · Enter 完成 · Esc 退出")
                }
            } else if is_en() {
                format!("Scroll Capturing · {total_w} × {total_h} px ({steps} stitched) · Scroll down · Enter Finish · Esc Exit")
            } else {
                format!(
                    "长截图捕获中 · {total_w} × {total_h} px（已拼 {steps} 次）· 滚轮向下滚动 · Enter 完成并剪裁 · Esc 退出"
                )
            };
            let pill_w = (tip.chars().count() as i32 * 11 + 26).min(w - 24).max(320);
            let pill_h = 30;
            let ty = if y1 + pill_h + 14 <= h {
                y1 + 10
            } else {
                (y0 - pill_h - 10).max(8)
            };
            let tx = x0.clamp(12, (w - pill_w - 12).max(12));
            fill_rect(hdc, (tx, ty, tx + pill_w, ty + pill_h), [0x1C, 0x22, 0x2C]);
            outline(hdc, (tx, ty, tx + pill_w, ty + pill_h), [0x26, 0x7A, 0xFF], 1);
            glass::caption(
                hdc,
                (tx + 8, ty, tx + pill_w - 8, ty + pill_h),
                &tip,
                12,
                [241, 245, 252],
            );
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
            // 长截图完成后的交互剪裁模式：先画出完整长图缩略视图，再用选区外压暗清晰呈现剪裁边界
            if app.phase == Phase::Annotating {
                if let (Some(result), Some(view)) = (&app.scroll_result, app.scroll_view) {
                    dim_rect(hdc, 0, 0, w, h, dim.max(165));
                    SetStretchBltMode(hdc, HALFTONE);
                    StretchBlt(
                        hdc,
                        view.0,
                        view.1,
                        (view.2 - view.0).max(1),
                        (view.3 - view.1).max(1),
                        result.dc,
                        0,
                        0,
                        result.width as i32,
                        result.height as i32,
                        SRCCOPY,
                    );
                }
            }

            // 2. 选区外压暗（长截图剪裁模式下，拖窄选区会让裁掉的边缘自然压暗）
            let outside_dim = if app.scroll_view.is_some() { 135 } else { dim };
            dim_rect(hdc, 0, 0, w, y0, outside_dim);
            dim_rect(hdc, 0, y1, w, h, outside_dim);
            dim_rect(hdc, 0, y0, x0, y1, outside_dim);
            dim_rect(hdc, x1, y0, w, y1, outside_dim);
            draw_selection_frame(hdc, (x0, y0, x1, y1), app);

            // 3. 标注
            if app.phase == Phase::Annotating {
                if let Some(result) = &app.scroll_result {
                    if app.scroll_view.is_none() {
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
                if let Some(prev) = editing_text_preview_shape(app) {
                    annotate::draw_text_editing_preview(
                        hdc,
                        &prev,
                        app.text_buf.is_empty(),
                        app.caret_visible,
                        app.text_caret,
                    );
                }
                // 选中的标注画出可交互拖拽控制点（框 8 点 / 文字序号贴纸 4 角缩放 / 顶部旋转柄 / 箭头首尾 2 点）
                if let Some(index) = app.selected {
                    if let Some(shape) = app.shapes.get(index) {
                        shape.draw_edit_handles(hdc, (0, 0));
                    }
                }
                let over_bar = toolbar::layout(app).is_some_and(|bar| bar.contains(app.cursor));
                // 序号工具：光标在选区内移动时直接以当前序号徽章样式跟随预览，点击即落印（对齐 PixPin）
                if app.tool == Tool::Number
                    && !over_bar
                    && app.shape_drag.is_none()
                    && app.drag.is_none()
                    && app.cursor.0 >= x0
                    && app.cursor.0 <= x1
                    && app.cursor.1 >= y0
                    && app.cursor.1 <= y1
                {
                    let mut stamp =
                        Shape::new(Tool::Number, app.cursor, app.color(), app.width_px);
                    stamp.text = app.next_number.to_string();
                    stamp.hollow_number = app.number_hollow;
                    stamp.draw(hdc, (0, 0), &sample);
                }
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
                    if is_en() {
                        format!(
                            "Click to select · Scroll wheel for parent/child ({}/{}) · Drag region · Double-click fullscreen · Esc exit",
                            app.win_depth + 1,
                            app.win_stack.len()
                        )
                    } else {
                        format!(
                            "单击选中 · 滚轮切换父/子层级 ({}/{}) · 拖动自选 · 双击全屏 · Esc 退出",
                            app.win_depth + 1,
                            app.win_stack.len()
                        )
                    }
                } else {
                    tr(
                        "单击选中此区域 · 拖动可自选区域 · 双击全屏 · C 复制色值 · Esc 退出",
                        "Click to select · Drag region · Double-click fullscreen · C copy color · Esc exit",
                    )
                    .to_owned()
                };
                let ty = (y1 + 8).min(h - 26);
                annotate::label(hdc, (x0 + 2).max(12), ty, &tip, 15, [235, 235, 235]);
            } else {
                dim_rect(hdc, 0, 0, w, y0_or_0(h), dim);
                crosshair(hdc, app.cursor);
                let tip = app.hint.as_deref().unwrap_or_else(|| {
                    tr(
                        "拖动选择区域 · 单击选窗口 · 双击全屏 · C 复制色值 · Esc 退出",
                        "Drag to select · Click window · Double-click fullscreen · C copy color · Esc exit",
                    )
                });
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
            // 自定义 HSV 拾色器的 2D SV 渐变板 + 彩虹色相条 + 彩虹外框色块直接写后备像素
            if let Some(hsv) = &d.hsv_picker {
                color_picker::draw_sv_square(
                    bits,
                    stride,
                    w,
                    h,
                    hsv.sv_rect,
                    hsv.hsv.0,
                    hsv.hsv.1,
                    hsv.hsv.2,
                );
                color_picker::draw_hue_bar(bits, stride, w, h, hsv.hue_rect, hsv.hsv.0);
            }
            for g in &d.graphics {
                if let color_picker::GraphicKind::RainbowSwatch(rgb) = g.kind {
                    color_picker::draw_rainbow_swatch(bits, stride, w, h, g.rect, rgb);
                }
            }
            for g in &d.graphics {
                color_picker::draw_graphic(hdc, g);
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

    // 左上角 PixPin 风格圆角胶囊：普通截图显示坐标与像素；长截图剪裁态显示真实导出分辨率
    let badge = if let (Some(result), Some(view)) = (&app.scroll_result, app.scroll_view) {
        let (sx0, sy0, sx1, sy1) =
            scroll::map_crop_to_full_res(rect, view, result.width, result.height);
        format!("{}  {} × {} px", tr("长截图剪裁", "Scroll Crop"), sx1 - sx0, sy1 - sy0)
    } else {
        format!(
            "{},{}  {} × {} px",
            x0 + app.origin.0,
            y0 + app.origin.1,
            x1 - x0,
            y1 - y0
        )
    };
    let pill_w = (badge.chars().count() as i32 * 9 + 22).max(110);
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
