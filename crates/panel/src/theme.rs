//! Win11 观感的配色与窗口修饰：浅灰为主，卡片靠一点点透明差叠出层次。
//!
//! 面板和设置页都从这里取色，想换肤只改一处分。窗口本身用
//! `SetLayeredWindowAttributes` 统一压到 96% 不透明，得到「压在桌面上有一点点透」
//! 的观感，又不至于让文字发虚。

use eframe::egui;
use clippin_core::config::Config;
use clippin_ui_kit::{Metrics, Role, Theme};

use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowLongPtrW, GetWindowThreadProcessId, SetLayeredWindowAttributes,
    SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_LAYERED,
};

/// 整窗不透明度：Win11 开始菜单观感的「一点点透」，再低字就发虚了。
const WINDOW_ALPHA: u8 = 238;
/// DWMWA_WINDOW_CORNER_PREFERENCE / DWMWCP_ROUND
const DWMWA_CORNER: u32 = 33;
const DWMWCP_ROUND: u32 = 2;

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

pub fn palette(dark: bool) -> Palette {
    let theme = if dark { Theme::Dark } else { Theme::Light };
    let base = rgb(Role::Base, theme);
    let surface = rgb(Role::Surface, theme);
    let text = rgb(Role::TextPrimary, theme);
    Palette {
        bg: base,
        sidebar: mix(base, surface, 0.55),
        card: surface,
        line: rgb(Role::Border, theme),
        text,
        weak: rgb(Role::TextSecondary, theme),
        accent: rgb(Role::Accent, theme),
        sel: rgb(Role::SelectedFill, theme),
        hover: mix(surface, text, 0.07),
        field: if dark { base } else { surface },
        danger: rgb(Role::Danger, theme),
        dark,
    }
}

pub fn current(ui: &egui::Ui) -> Palette {
    palette(is_dark(ui))
}

pub fn is_dark(ui: &egui::Ui) -> bool {
    ui.visuals().dark_mode
}

/// 主题 + 字号一次性落到 egui 上。
pub fn apply_look(ctx: &egui::Context, config: &Config) {
    let dark = match config.theme.to_ascii_lowercase().as_str() {
        "light" => false,
        "dark" => true,
        _ => !clippin_core::shell::system_uses_light_theme(),
    };
    let p = palette(dark);

    let mut visuals = if dark {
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
        style.visuals.menu_corner_radius = (Metrics::RADIUS_SURFACE as u8).into();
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

/// 给当前窗口挂上圆角 + 96% 不透明。首帧调一次即可。
pub fn dress_window() {
    unsafe {
        let hwnd = find_own_window();
        if hwnd.is_null() {
            return;
        }
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CORNER,
            &corner as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED as isize);
        let _ = SetLayeredWindowAttributes(hwnd, 0, WINDOW_ALPHA, 0x0000_0002);
    }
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
