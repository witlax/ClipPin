//! Win11 观感的配色与窗口修饰：浅灰为主，卡片靠一点点透明差叠出层次。
//!
//! 面板和设置页都从这里取色，想换肤只改一处分。窗口本身用
//! `SetLayeredWindowAttributes` 统一压到 96% 不透明，得到「压在桌面上有一点点透」
//! 的观感，又不至于让文字发虚。

use eframe::egui;
use clippin_core::config::Config;
use clippin_ui_kit::{Metrics, Role, Theme};

use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
    IsWindowVisible, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW,
    SetWindowPos, GWL_EXSTYLE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

/// 整窗不透明度默认 96%（约 245），用户可在设置中调节 55%~100%。
const WINDOW_ALPHA_DEFAULT: u8 = 245;
/// DWMWA_WINDOW_CORNER_PREFERENCE / DWMWCP_ROUND
const DWMWA_CORNER: u32 = 33;
const DWMWCP_ROUND: u32 = 2;

/// 存在 egui context data 中的自定义主题覆盖色，让所有 `theme::current(ui)` 自动生效。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ThemeOverrides {
    accent: Option<[u8; 3]>,
    panel_bg: Option<[u8; 3]>,
}

fn overrides_id() -> egui::Id {
    egui::Id::NULL.with("clippin_theme_overrides")
}

/// 计算相对亮度（0.0=黑，1.0=白），用于自定义背景色时自动保证 >= 4.5:1 对比度。
fn perceived_luma(c: egui::Color32) -> f32 {
    (0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32) / 255.0
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// 窗口底
    pub bg: egui::Color32,
    /// 侧栏（比底稍深，压出层次）
    #[allow(dead_code)]
    pub sidebar: egui::Color32,
    /// 卡片/列表容器
    pub card: egui::Color32,
    /// 分隔线、卡片描边
    pub line: egui::Color32,
    pub text: egui::Color32,
    pub weak: egui::Color32,
    pub accent: egui::Color32,
    /// 选中行底色
    pub sel: egui::Color32,
    /// 悬停行底色
    pub hover: egui::Color32,
    /// 输入框底
    pub field: egui::Color32,
    /// 失败/危险提示色（只用于错误和破坏性动作）。
    pub danger: egui::Color32,
    pub dark: bool,
}

fn rgb(role: Role, theme: Theme) -> egui::Color32 {
    let [r, g, b] = role.rgb(theme);
    egui::Color32::from_rgb(r, g, b)
}

fn mix(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    egui::Color32::from_rgb(ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()))
}

#[allow(dead_code)]
pub fn palette(dark: bool) -> Palette {
    palette_with_overrides(dark, ThemeOverrides::default())
}

fn palette_with_overrides(dark: bool, ov: ThemeOverrides) -> Palette {
    let theme = if dark { Theme::Dark } else { Theme::Light };
    let mut base = rgb(Role::Base, theme);
    let mut surface = rgb(Role::Surface, theme);
    let mut text = rgb(Role::TextPrimary, theme);
    let mut weak = rgb(Role::TextSecondary, theme);
    let mut line = rgb(Role::Border, theme);
    let mut effective_dark = dark;

    if let Some([r, g, b]) = ov.panel_bg {
        let custom_bg = egui::Color32::from_rgb(r, g, b);
        let luma = perceived_luma(custom_bg);
        effective_dark = luma < 0.48;
        surface = custom_bg;
        if effective_dark {
            base = mix(custom_bg, egui::Color32::BLACK, 0.22);
            text = egui::Color32::from_rgb(0xF1, 0xF5, 0xFA);
            weak = egui::Color32::from_rgb(0xAD, 0xB8, 0xC8);
            line = mix(custom_bg, egui::Color32::WHITE, 0.16);
        } else {
            base = mix(custom_bg, egui::Color32::BLACK, 0.055);
            text = egui::Color32::from_rgb(0x14, 0x1A, 0x24);
            weak = egui::Color32::from_rgb(0x4E, 0x5B, 0x6E);
            line = mix(custom_bg, egui::Color32::BLACK, 0.13);
        }
    }

    let accent = ov
        .accent
        .map(|[r, g, b]| egui::Color32::from_rgb(r, g, b))
        .unwrap_or_else(|| rgb(Role::Accent, theme));
    let sel = if ov.accent.is_some() || ov.panel_bg.is_some() {
        mix(surface, accent, if effective_dark { 0.24 } else { 0.12 })
    } else {
        rgb(Role::SelectedFill, theme)
    };
    let hover = mix(surface, text, if effective_dark { 0.09 } else { 0.065 });

    Palette {
        bg: base,
        sidebar: mix(base, surface, 0.55),
        card: surface,
        line,
        text,
        weak,
        accent,
        sel,
        hover,
        field: if effective_dark { base } else { surface },
        danger: rgb(Role::Danger, theme),
        dark: effective_dark,
    }
}

pub fn palette_for(config: &Config) -> Palette {
    let dark = match config.theme.to_ascii_lowercase().as_str() {
        "light" => false,
        "dark" => true,
        _ => !clippin_core::shell::system_uses_light_theme(),
    };
    let ov = ThemeOverrides {
        accent: clippin_core::config::parse_hex_rgb(&config.theme_accent),
        panel_bg: clippin_core::config::parse_hex_rgb(&config.panel_bg_color),
    };
    palette_with_overrides(dark, ov)
}

pub fn current(ui: &egui::Ui) -> Palette {
    let ov = ui
        .ctx()
        .data(|d| d.get_temp::<ThemeOverrides>(overrides_id()))
        .unwrap_or_default();
    palette_with_overrides(is_dark(ui), ov)
}

pub fn is_dark(ui: &egui::Ui) -> bool {
    ui.visuals().dark_mode
}

/// 主题 + 自定义强调色/背景色 + 字号一次性落到 egui 上。
pub fn apply_look(ctx: &egui::Context, config: &Config) {
    let dark = match config.theme.to_ascii_lowercase().as_str() {
        "light" => false,
        "dark" => true,
        _ => !clippin_core::shell::system_uses_light_theme(),
    };
    let ov = ThemeOverrides {
        accent: clippin_core::config::parse_hex_rgb(&config.theme_accent),
        panel_bg: clippin_core::config::parse_hex_rgb(&config.panel_bg_color),
    };
    ctx.data_mut(|d| d.insert_temp(overrides_id(), ov));
    let p = palette_with_overrides(dark, ov);

    let mut visuals = if p.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = p.bg;
    visuals.window_fill = p.bg;
    visuals.faint_bg_color = p.card;
    visuals.extreme_bg_color = p.field;
    visuals.window_stroke = egui::Stroke::new(1.0, p.line);
    visuals.window_corner_radius = (Metrics::RADIUS_SURFACE as u8).into();
    visuals.menu_corner_radius = (Metrics::RADIUS_SURFACE as u8).into();
    visuals.override_text_color = Some(p.text);
    visuals.selection.bg_fill = p.sel;
    visuals.selection.stroke = egui::Stroke::new(1.0, p.accent);
    visuals.hyperlink_color = p.accent;

    visuals.widgets.noninteractive.bg_fill = egui::Color32::TRANSPARENT;
    visuals.widgets.noninteractive.weak_bg_fill = egui::Color32::TRANSPARENT;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, p.line);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, p.text);
    visuals.widgets.inactive.weak_bg_fill = p.hover;
    visuals.widgets.inactive.bg_fill = egui::Color32::TRANSPARENT;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, p.line);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, p.text);
    visuals.widgets.hovered.weak_bg_fill = p.hover;
    visuals.widgets.hovered.bg_fill = p.hover;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, p.line);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, p.text);
    visuals.widgets.active.weak_bg_fill = p.sel;
    visuals.widgets.active.bg_fill = p.sel;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, p.accent);
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0, p.accent);
    visuals.widgets.open.weak_bg_fill = p.hover;
    visuals.widgets.open.bg_fill = p.card;
    visuals.widgets.open.fg_stroke = egui::Stroke::new(1.0, p.text);

    for state in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        state.corner_radius = (Metrics::RADIUS_BUTTON as u8).into();
    }

    ctx.set_visuals(visuals);

    let m = Metrics::new(ctx.pixels_per_point().max(1.0));
    let size = config.panel_font_size.clamp(11.0, 20.0);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (
                egui::TextStyle::Heading,
                egui::FontId::proportional((size + 2.0).max(Metrics::FONT_TITLE)),
            ),
            (egui::TextStyle::Body, egui::FontId::proportional(size)),
            (egui::TextStyle::Button, egui::FontId::proportional(size)),
            (
                egui::TextStyle::Small,
                egui::FontId::proportional((size - 2.0).max(Metrics::FONT_SECONDARY)),
            ),
            (egui::TextStyle::Monospace, egui::FontId::monospace(size)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(Metrics::SPACE_2, m.px_f32(6.0));
        style.spacing.icon_spacing = m.px_f32(Metrics::SPACE_2);
        style.spacing.button_padding = egui::vec2(m.px_f32(Metrics::SPACE_2), m.px_f32(4.0));
        style.spacing.menu_margin = egui::Margin::same(Metrics::SPACE_2 as i8);
        // Win11 Fluent 悬浮细滚动条
        style.spacing.scroll = egui::style::ScrollStyle::floating();
        style.spacing.scroll.bar_width = 5.0;
        style.spacing.scroll.floating_width = 3.0;
        style.spacing.scroll.bar_inner_margin = 3.0;
        style.visuals.menu_corner_radius = (Metrics::RADIUS_SURFACE as u8).into();
        style.visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, p.line);
        style.visuals.widgets.hovered.bg_stroke =
            egui::Stroke::new(1.0, p.accent.gamma_multiply(0.55));
    });
}

/// 圆角卡片：浅底 + 细描边，比 `Frame::group` 更接近 Win11 的观感。
pub fn card(p: &Palette, radius: u8) -> egui::Frame {
    egui::Frame::new()
        .fill(p.card)
        .stroke(egui::Stroke::new(1.0, p.line))
        .corner_radius(radius)
        .inner_margin(egui::Margin::symmetric(12, 10))
}

/// 直接按 0..=255 字节不透明度刷新当前可见主窗口（用于弹出渐入动画与剪贴板背景不透明度）。
/// 返回是否成功命中并设置主窗口句柄（首帧窗口未可见时返回 false 便于下一帧补设）。
pub fn set_window_alpha_byte(alpha: u8) -> bool {
    unsafe {
        let hwnd = find_own_window();
        if hwnd.is_null() {
            return false;
        }
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CORNER,
            &corner as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if (style & WS_EX_LAYERED as isize) == 0 {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED as isize);
        }
        SetLayeredWindowAttributes(hwnd, 0, alpha, 0x0000_0002) != 0
    }
}

/// 把百分比不透明度（55..=100）换算成 Win32 分层窗口 alpha 字节（140..=255）。
pub fn opacity_pct_to_alpha(opacity_pct: u8) -> u8 {
    let pct = opacity_pct.clamp(55, 100);
    ((pct as f32 / 100.0) * 255.0).round().clamp(140.0, 255.0) as u8
}

/// 给当前可见主窗口挂上圆角 + 指定不透明度（55..=100%）。支持运行时实时调整。
#[allow(dead_code)]
pub fn dress_window_with_opacity(opacity_pct: u8) -> bool {
    set_window_alpha_byte(opacity_pct_to_alpha(opacity_pct))
}

/// 给当前窗口挂上圆角 + 100% 不透明（用于设置页、图片预览等主窗口，不受剪贴板透明度影响）。
pub fn dress_window() {
    let _ = WINDOW_ALPHA_DEFAULT;
    let _ = set_window_alpha_byte(255);
}

/// 切换剪贴板主窗口的「不抢焦点（WS_EX_NOACTIVATE）」属性：
/// - `enable = true`：点击、滚轮、切分类、粘贴都不会夺走目标应用的焦点，原输入框与光标保持不动；
/// - `enable = false`：展开搜索框需要键盘输入文字时临时恢复可激活，支持正常中英文输入法。
pub fn set_no_activate(enable: bool) -> bool {
    unsafe {
        let hwnd = find_own_window();
        if hwnd.is_null() {
            return false;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let flags = (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as isize;
        let next = if enable {
            style | flags
        } else {
            style & !(WS_EX_NOACTIVATE as isize)
        };
        if next != style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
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
        true
    }
}

/// 搜索框展开时主动激活面板窗口，确保中文输入法与光标正确落入搜索输入框。
pub fn activate_own_window() {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    unsafe {
        let hwnd = find_own_window();
        if hwnd.is_null() {
            return;
        }
        let _ = set_no_activate(false);
        if SetForegroundWindow(hwnd) != 0 {
            return;
        }
        let fg = GetForegroundWindow();
        let fg_tid = GetWindowThreadProcessId(fg, std::ptr::null_mut());
        let me_tid = GetCurrentThreadId();
        if fg_tid != 0 && fg_tid != me_tid {
            AttachThreadInput(me_tid, fg_tid, 1);
            let _ = SetForegroundWindow(hwnd);
            AttachThreadInput(me_tid, fg_tid, 0);
        }
    }
}

/// 关闭搜索框后把前台焦点礼貌还给呼出前的原窗口。
pub fn restore_foreground_window(target: isize) {
    if target == 0 {
        return;
    }
    unsafe {
        let _ = SetForegroundWindow(target as HWND);
    }
}

/// 返回当前可见主窗口句柄（用于判断前台窗口是否仍是自身）。
pub fn own_window_hwnd() -> isize {
    find_own_window() as isize
}

/// 判断屏幕物理坐标 `(x, y)` 是否落在本进程任一可见窗口内（含剪贴板主窗与悬浮预览窗）。
pub fn point_in_own_visible_windows(x: i32, y: i32) -> bool {
    struct HitCtx {
        pid: u32,
        x: i32,
        y: i32,
        hit: bool,
    }
    unsafe extern "system" fn hit_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        let ctx = &mut *(lparam as *mut HitCtx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != ctx.pid || IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut r) == 0 || (r.right - r.left) < 40 || (r.bottom - r.top) < 40 {
            return 1;
        }
        if ctx.x >= r.left && ctx.x <= r.right && ctx.y >= r.top && ctx.y <= r.bottom {
            ctx.hit = true;
            return 0;
        }
        1
    }
    let mut ctx = HitCtx {
        pid: unsafe { GetCurrentProcessId() },
        x,
        y,
        hit: false,
    };
    unsafe {
        EnumWindows(Some(hit_proc), &mut ctx as *mut HitCtx as LPARAM);
    }
    ctx.hit
}

/// 把当前可见主窗口相对锚点纵坐标平滑偏移 `dy_px` 物理像素（用于剪贴板弹出上浮动画）。
pub fn set_window_top_pos(base_x: i32, y: i32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    };
    unsafe {
        let hwnd = find_own_window();
        if hwnd.is_null() {
            return;
        }
        let _ = SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            base_x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// 读取当前可见主窗口左上角物理坐标 `(x, y)`。
pub fn current_window_pos() -> Option<(i32, i32)> {
    unsafe {
        let hwnd = find_own_window();
        if hwnd.is_null() {
            return None;
        }
        let mut rect: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return None;
        }
        Some((rect.left, rect.top))
    }
}

/// 读取当前鼠标指针的物理屏幕坐标 `(x, y)`（用于非激活态无闪烁拖动剪贴板窗口）。
pub fn cursor_screen_pos() -> Option<(i32, i32)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt) != 0 {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }
}

/// 检查鼠标左键当前是否处于物理按下状态。
pub fn left_mouse_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    unsafe { (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0 }
}

/// 在首帧真实 Win32 物理坐标系下二次校准窗口位置：
/// 彻底消除高 DPI / 混合多屏 / 任务栏位置变化导致的屏幕边缘半遮挡或越界问题。
pub fn clamp_window_to_cursor_work_area(anchor_cursor: bool) {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO,
        MONITOR_DEFAULTTONEAREST,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    };
    unsafe {
        let hwnd = find_own_window();
        if hwnd.is_null() {
            return;
        }
        let mut rect: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return;
        }
        let pw = (rect.right - rect.left).max(1);
        let ph = (rect.bottom - rect.top).max(1);

        let mut pt = POINT { x: 0, y: 0 };
        let have_cursor = GetCursorPos(&mut pt) != 0;
        let monitor = if anchor_cursor && have_cursor {
            MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        };
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let w = info.rcWork;
        let (nx, ny) = if anchor_cursor && have_cursor {
            crate::place_popup_in_work_area(
                (pt.x, pt.y),
                (w.left, w.top, w.right, w.bottom),
                (pw, ph),
                12,
            )
        } else {
            let margin = 12;
            let min_x = w.left + margin;
            let max_x = (w.right - pw - margin).max(w.left);
            let min_y = w.top + margin;
            let max_y = (w.bottom - ph - margin).max(w.top);
            (
                rect.left.clamp(min_x, max_x),
                rect.top.clamp(min_y, max_y),
            )
        };
        if (nx - rect.left).abs() > 1 || (ny - rect.top).abs() > 1 {
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                nx,
                ny,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
    let me = GetCurrentProcessId();
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid != me {
        return 1;
    }
    // 跳过 winit/IME/OpenGL 隐藏辅助窗口，精确命中真正可见的 ClipPin 主窗口
    if IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let mut r: RECT = std::mem::zeroed();
    if GetWindowRect(hwnd, &mut r) == 0 || (r.right - r.left) < 60 || (r.bottom - r.top) < 60 {
        return 1;
    }
    let out = lparam as *mut HWND;
    if !out.is_null() {
        *out = hwnd;
        return 0;
    }
    1
}

fn find_own_window() -> HWND {
    let mut found: HWND = std::ptr::null_mut();
    unsafe {
        EnumWindows(Some(enum_proc), &mut found as *mut HWND as LPARAM);
    }
    found
}
