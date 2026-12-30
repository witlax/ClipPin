#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 历史面板 + 设置页：独立进程，按需启动，关闭即退。

mod icons;
mod keys;
mod noactivate;
mod paste;
mod settings;
mod theme;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use eframe::egui;
use clippin_core::db::Store;
use clippin_core::i18n::{self, is_en, tr};
use clippin_core::model::{ClipItem, ItemKind};
use clippin_core::{config::Config, paths};
use clippin_ui_kit::{action, ActionId, Metrics};

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

/// 历史面板默认尺寸（窄巧紧凑，可继续拉小到 320×380 或拖大）。
const PANEL_W: f32 = Metrics::PANEL_DEFAULT_W;
const PANEL_H: f32 = Metrics::PANEL_DEFAULT_H;
/// 用户手动调过尺寸就记住，但仍然夹在这个范围里，避免下次开成一条缝。
const PANEL_MIN_W: f32 = Metrics::PANEL_MIN_W;
const PANEL_MIN_H: f32 = Metrics::PANEL_MIN_H;
const PANEL_MAX_W: f32 = 1200.0;
const PANEL_MAX_H: f32 = 1100.0;
/// 设置页走「左导航 + 右内容」，要的是横宽，不是纵高。
const SETTINGS_W: f32 = 900.0;
const SETTINGS_H: f32 = 690.0;
/// 独立图片预览查看器默认尺寸。
const VIEWER_W: f32 = 820.0;
const VIEWER_H: f32 = 620.0;
/// 卡片视图里一张卡的高度（缩略图 78 高 + 上下留白）。
const CARD_H: f32 = 58.0;
/// 列表右侧悬停次动作的间隔与右侧内缩（DIP）。
const ROW_ACTION_GAP: f32 = 1.0;
const ROW_ACTION_INSET: f32 = 4.0;

/// 历史列表每页条数（滚动/选到底部时按需追加下一页）。
const PAGE_LIMIT: usize = 300;

/// 菜单宽度：留足空间放下「贴图（当前剪贴板）」等快捷项。
const MENU_W: f32 = 168.0;

fn main() -> eframe::Result {
    clippin_core::logging::install_panic_hook("panel");
    unsafe {
        use windows_sys::Win32::UI::HiDpi::{
            SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let focus = parse_focus();
    let settings_mode = std::env::args().any(|a| a == "--settings");
    let search_mode = std::env::args().any(|a| a == "--search");
    let view_image_path = parse_arg_value("--view");
    // 常规剪贴板呼出走「不抢焦点」模式：原应用的输入框与光标绝不失焦、不消失。
    let non_activating = !settings_mode && view_image_path.is_none() && !search_mode;
    // 配置以 daemon 生效值为准（附带修订号）；daemon 不在时退回本地文件。
    let (config, config_rev) = fetch_config_snapshot().unwrap_or_else(|| (Config::load(), 0));
    i18n::set_lang_str(&config.language);
    let store = Store::open_readonly(&paths::db_path()).ok();

    let mut viewport = egui::ViewportBuilder::default()
        .with_min_inner_size([PANEL_MIN_W, PANEL_MIN_H])
        .with_decorations(false)
        .with_active(!non_activating);

    // 任务栏/Alt+Tab 的窗口图标：不设就会显示 eframe 自带的默认图标（那个四点的黑方块）。
    if let Some(img) = load_app_icon(64) {
        let mut rgba = Vec::with_capacity(img.pixels().len() * 4);
        for p in img.pixels() {
            rgba.extend_from_slice(&p.to_array());
        }
        viewport = viewport.with_icon(std::sync::Arc::new(egui::IconData {
            rgba,
            width: img.width() as u32,
            height: img.height() as u32,
        }));
    }
    // 设置页 / 独立看图窗都是普通窗口：不置顶、不贴光标、居中显示。
    if settings_mode {
        viewport = viewport
            .with_inner_size([SETTINGS_W, SETTINGS_H])
            .with_position(centered(SETTINGS_W, SETTINGS_H))
            .with_resizable(true);
    } else if view_image_path.is_some() {
        viewport = viewport
            .with_title(tr("ClipPin 图片预览", "ClipPin Image Viewer"))
            .with_inner_size([VIEWER_W, VIEWER_H])
            .with_position(centered(VIEWER_W, VIEWER_H))
            .with_resizable(true);
    } else {
        // 上次拖过的尺寸优先，没拖过就用默认；位置仍然贴光标。
        let (w, h) = remembered_size(&config);
        viewport = viewport
            .with_inner_size([w, h])
            .with_resizable(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_position(near_cursor(w, h));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "ClipPin",
        options,
        Box::new(move |cc| {
            install_fonts(&cc.egui_ctx);
            theme::apply_look(&cc.egui_ctx, &config);
            let mut app = PanelApp::new(store, focus, config, config_rev);
            if settings_mode {
                app.open_settings();
            } else if let Some(path) = view_image_path {
                app.open_image_viewer(path);
            } else {
                app.no_activate_mode = non_activating;
                app.start_hooks(&cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )
}

/// 查询主屏/当前屏 DPI 缩放比（GetDpiForMonitor 优先，失败回退 LOGPIXELSX）。
fn monitor_scale(monitor: windows_sys::Win32::Graphics::Gdi::HMONITOR) -> f32 {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, ReleaseDC, LOGPIXELSX};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    unsafe {
        let mut dx = 0u32;
        let mut dy = 0u32;
        if !monitor.is_null() && GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx >= 96 {
            return (dx as f32 / 96.0).clamp(1.0, 4.0);
        }
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() {
            return 1.0;
        }
        let dpi = GetDeviceCaps(dc, LOGPIXELSX as i32) as f32;
        ReleaseDC(std::ptr::null_mut(), dc);
        (dpi / 96.0).clamp(1.0, 4.0)
    }
}

/// 纯几何弹窗定位（物理像素坐标系）：
/// - 优先在光标右下方弹出，靠近右缘自动翻到左侧，靠近底缘/任务栏自动翻到上方；
/// - 最终严格夹在 `work` 内并保留 `margin` 安全边距，绝不出现边缘半遮挡或越界。
pub(crate) fn place_popup_in_work_area(
    cursor: (i32, i32),
    work: (i32, i32, i32, i32),
    win_size: (i32, i32),
    margin: i32,
) -> (i32, i32) {
    let (cx, cy) = cursor;
    let (wl, wt, wr, wb) = work;
    let (pw, ph) = (win_size.0.max(1), win_size.1.max(1));
    let work_w = (wr - wl).max(1);
    let work_h = (wb - wt).max(1);
    let mx = margin.min((work_w - pw).max(0) / 2);
    let my = margin.min((work_h - ph).max(0) / 2);

    let min_x = wl + mx;
    let max_x = (wr - pw - mx).max(wl);
    let min_y = wt + my;
    let max_y = (wb - ph - my).max(wt);

    // 水平：优先光标右侧 +10px，右侧放不下翻到左侧 -10px，再不行居中于光标并夹进工作区
    let right_x = cx + 10;
    let left_x = cx - pw - 10;
    let x = if right_x + pw <= wr - mx && right_x >= min_x {
        right_x
    } else if left_x >= min_x && left_x + pw <= wr - mx {
        left_x
    } else {
        (cx - pw / 2).clamp(min_x, max_x)
    };

    // 垂直：优先光标下方 +14px，下方放不下翻到上方 -14px，再不行居中于光标并夹进工作区
    let below_y = cy + 14;
    let above_y = cy - ph - 14;
    let y = if below_y + ph <= wb - my && below_y >= min_y {
        below_y
    } else if above_y >= min_y && above_y + ph <= wb - my {
        above_y
    } else {
        (cy - ph / 2).clamp(min_y, max_y)
    };

    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}

/// 设置页居中（按当前光标所在显示器工作区与真实 DPI 缩放换算逻辑坐标）。
fn centered(w: f32, h: f32) -> [f32; 2] {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut pt);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return [240.0, 100.0];
        }
        let scale = monitor_scale(monitor);
        let work = info.rcWork;
        let pw = (w * scale).round() as i32;
        let ph = (h * scale).round() as i32;
        let px = work.left + ((work.right - work.left) - pw) / 2;
        let py = work.top + ((work.bottom - work.top) - ph) / 2;
        let px = px.clamp(work.left + 8, (work.right - pw - 8).max(work.left));
        let py = py.clamp(work.top + 8, (work.bottom - ph - 8).max(work.top));
        [px as f32 / scale, py as f32 / scale]
    }
}

/// 配置里记的窗口尺寸；没记过或记的值不合规，就用默认。
fn remembered_size(config: &Config) -> (f32, f32) {
    let w = if config.panel_w.is_finite() && config.panel_w >= PANEL_MIN_W {
        config.panel_w
    } else {
        PANEL_W
    };
    let h = if config.panel_h.is_finite() && config.panel_h >= PANEL_MIN_H {
        config.panel_h
    } else {
        PANEL_H
    };
    (w.min(PANEL_MAX_W), h.min(PANEL_MAX_H))
}

/// 面板贴光标弹出：先按显示器真实 DPI 转物理像素并安全夹取，再换算逻辑点传给 winit，
/// 首帧还会通过 Win32 `clamp_window_to_cursor_work_area` 二次兜底。
fn near_cursor(w: f32, h: f32) -> [f32; 2] {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        if GetCursorPos(&mut pt) == 0 {
            return [160.0, 120.0];
        }
    }
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let monitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    unsafe {
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return [pt.x as f32, pt.y as f32];
        }
    }
    let scale = monitor_scale(monitor);
    let pw = (w * scale).round() as i32;
    let ph = (h * scale).round() as i32;
    let work = info.rcWork;
    let (px, py) = place_popup_in_work_area(
        (pt.x, pt.y),
        (work.left, work.top, work.right, work.bottom),
        (pw, ph),
        (12.0 * scale).round() as i32,
    );
    [px as f32 / scale, py as f32 / scale]
}

/// 图片「另存为」的保存对话框；取消返回 None。用 Comdlg32 的 GetSaveFileNameW。
fn pick_save_path(src: &std::path::Path) -> Option<std::path::PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetSaveFileNameW, OPENFILENAMEW, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
    };
    let name = src
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "clippin.png".to_owned());
    let mut buf = vec![0u16; 1024];
    for (i, c) in name.encode_utf16().take(buf.len() - 1).enumerate() {
        buf[i] = c;
    }
    let filter: Vec<u16> = tr(
        "PNG 图片\0*.png\0JPG 图片\0*.jpg;*.jpeg\0所有文件\0*.*\0",
        "PNG Image\0*.png\0JPG Image\0*.jpg;*.jpeg\0All Files\0*.*\0",
    )
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = clippin_core::shell::foreground_window();
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST;
    if unsafe { GetSaveFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let end = buf.iter().position(|c| *c == 0).unwrap_or(0);
    let target = String::from_utf16_lossy(&buf[..end]);
    if target.is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(target))
    }
}

fn parse_arg_value(flag: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == flag {
            return args.next();
        }
    }
    None
}

fn parse_focus() -> Option<isize> {
    parse_arg_value("--focus").and_then(|v| v.parse().ok())
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();

    // 图标先装：嵌入式图标字体，和系统里有没有装什么字体无关。
    fonts.font_data.insert(
        icons::FAMILY.to_owned(),
        Arc::new(egui::FontData::from_static(icons::BYTES)),
    );
    fonts.families.insert(
        egui::FontFamily::Name(icons::FAMILY.into()),
        vec![icons::FAMILY.to_owned()],
    );

    // 彩色 Emoji 字体：内置表情页和分组栏的两个小图标都靠它
    if let Ok(bytes) = std::fs::read("C:\\Windows\\Fonts\\seguiemj.ttf") {
        fonts.font_data.insert(
            "emoji".to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        fonts.families.insert(
            egui::FontFamily::Name("emoji".into()),
            vec!["emoji".to_owned()],
        );
    }

    let candidates = [
        "C:/Windows/Fonts/msyh.ttc",
        "C:/Windows/Fonts/simhei.ttf",
        "C:/Windows/Fonts/simsun.ttc",
    ];
    let cjk = candidates.iter().find_map(|path| std::fs::read(path).ok());
    // 标题与选中项用真正的粗体字面（雅黑 Bold）；没有粗体文件时退回常规字面。
    let bold = std::fs::read("C:/Windows/Fonts/msyhbd.ttc").ok();
    if let Some(bytes) = cjk {
        fonts.font_data.insert(
            "cjk".to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, "cjk".to_owned());
        }
        let bold_bytes = bold.unwrap_or_else(|| {
            std::fs::read(candidates[0]).unwrap_or_default()
        });
        if !bold_bytes.is_empty() {
            fonts.font_data.insert(
                "cjk-bold".to_owned(),
                Arc::new(egui::FontData::from_owned(bold_bytes)),
            );
            fonts.families.insert(
                egui::FontFamily::Name("bold".into()),
                vec!["cjk-bold".to_owned(), "cjk".to_owned()],
            );
        }
    }
    ctx.set_fonts(fonts);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Text,
    Image,
    Files,
    Pinned,
    /// 表情包 / 图库：和其它分类一样在当前面板里切换，不另开页面。
    Emoji,
}

/// 次行筛选顺序：全部、文本、图片、文件、置顶。
const LIST_FILTERS: [Filter; 5] = [
    Filter::All,
    Filter::Text,
    Filter::Image,
    Filter::Files,
    Filter::Pinned,
];

impl Filter {
    fn label(self) -> &'static str {
        match self {
            Filter::Emoji => tr("表情", "Emoji"),
            other => action(other.action_id()).label(is_en()),
        }
    }

    #[allow(dead_code)]
    fn icon(self) -> char {
        action(self.action_id()).icon.code()
    }

    fn action_id(self) -> ActionId {
        match self {
            Filter::All => ActionId::FilterAll,
            Filter::Text => ActionId::FilterText,
            Filter::Image => ActionId::FilterImage,
            Filter::Files => ActionId::FilterFiles,
            Filter::Pinned => ActionId::FilterPinned,
            Filter::Emoji => ActionId::Gallery,
        }
    }

    /// 下推到 SQL 的类型过滤；`None` 表示不按类型限制。
    /// `(kinds, pinned_only, is_entry_placeholder)`。
    fn query_plan(self) -> (Option<Vec<ItemKind>>, bool, bool) {
        match self {
            Filter::All => (None, false, false),
            Filter::Text => (Some(vec![ItemKind::Text]), false, false),
            Filter::Image => (Some(vec![ItemKind::Image]), false, false),
            Filter::Files => (Some(vec![ItemKind::Files]), false, false),
            Filter::Pinned => (None, true, false),
            Filter::Emoji => (None, false, true),
        }
    }
}

enum Action {
    Pin(i64),
    Delete(i64),
    /// 多选批量删除。
    DeleteMany(Vec<i64>),
    Paste(usize),
    Copy(usize),
    /// 文件条目：只把路径文本写进剪贴板。
    CopyPath(usize),
    /// 图片条目：用 clippin-ocr 打开识别窗口。
    Ocr(String),
    /// 图片条目：另存为文件（弹出保存对话框）。
    SaveAs(String),
    /// 图片条目：直接贴到桌面最上层（clippin-pin）。
    PinWindow(String),
    /// 图片条目：在独立交互看图窗口里打开（支持缩放/拖动/复制/保存/贴图/OCR）。
    ViewImage(String),
    /// 图片条目：收藏到表情包。
    CollectEmoji(String),
    /// 表情直达输入框：Unicode 文本表情。
    #[allow(dead_code)]
    PasteEmojiText(String),
    /// 表情直达输入框：图库里的图片路径。
    #[allow(dead_code)]
    PasteEmojiImage(String),
}

/// 表情页当前选中的一项（用于双击/回车粘贴）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum EmojiPick {
    /// 内置 Unicode 表情。
    Text(String),
    /// 收藏到图库的图片路径。
    Image(std::path::PathBuf),
}

/// 列表的两种看法：一行一条（信息密度）与卡片（图片直接看见）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    List,
    Card,
}

#[allow(dead_code)]
impl ViewMode {
    fn from_config(value: &str) -> Self {
        if value.eq_ignore_ascii_case("card") {
            ViewMode::Card
        } else {
            ViewMode::List
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            ViewMode::List => "list",
            ViewMode::Card => "card",
        }
    }
}

/// 清除对话框里的时间范围（对齐 Edge「清除浏览数据」的那几个档）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClearRange {
    Hour,
    Day,
    Week,
    Month,
    All,
}

impl ClearRange {
    const ALL: [ClearRange; 5] = [
        ClearRange::Hour,
        ClearRange::Day,
        ClearRange::Week,
        ClearRange::Month,
        ClearRange::All,
    ];

    fn label(self) -> &'static str {
        match self {
            ClearRange::Hour => tr("最近 1 小时", "Last hour"),
            ClearRange::Day => tr("最近 24 小时", "Last 24 hours"),
            ClearRange::Week => tr("最近 7 天", "Last 7 days"),
            ClearRange::Month => tr("最近 4 周", "Last 4 weeks"),
            ClearRange::All => tr("全部", "All time"),
        }
    }

    fn secs(self) -> i64 {
        match self {
            ClearRange::Hour => 3_600,
            ClearRange::Day => 86_400,
            ClearRange::Week => 7 * 86_400,
            ClearRange::Month => 28 * 86_400,
            ClearRange::All => 0,
        }
    }

    /// 截止时间点：`now - secs`；「全部」用 0 表示不限。
    fn cutoff(self) -> i64 {
        let secs = self.secs();
        if secs == 0 {
            0
        } else {
            clippin_core::db::now_ts() - secs
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    History,
    Settings,
    ImageViewer,
}

struct ImageViewerState {
    path: String,
    texture: Option<egui::TextureHandle>,
    nat_size: (u32, u32),
    file_bytes: u64,
    zoom: f32,
    fit: bool,
    pan: egui::Vec2,
    load_err: Option<String>,
}

/// 把 exe 里嵌入的图标（资源 ID 1，见 build_icon.rs）取出来转成 egui 纹理。
///
/// 走 `LoadImageW` + `GetDIBits` 而不是解码 .ico：图标已经在 exe 资源里了，
/// 省一个 ico 解码依赖，也不用管多尺寸挑选。
fn load_app_icon(size: i32) -> Option<egui::ColorImage> {
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DestroyIcon, GetIconInfo, LoadImageW, ICONINFO, IMAGE_ICON, LR_DEFAULTCOLOR,
    };
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let hicon = LoadImageW(
            hinst,
            std::ptr::without_provenance::<u16>(1),
            IMAGE_ICON,
            size,
            size,
            LR_DEFAULTCOLOR,
        );
        if hicon.is_null() {
            return None;
        }
        let mut info: ICONINFO = std::mem::zeroed();
        if GetIconInfo(hicon, &mut info) == 0 {
            DestroyIcon(hicon);
            return None;
        }
        let mut bm: BITMAP = std::mem::zeroed();
        if GetObjectW(
            info.hbmColor,
            std::mem::size_of::<BITMAP>() as i32,
            &mut bm as *mut _ as *mut _,
        ) == 0
        {
            DeleteObject(info.hbmColor);
            DeleteObject(info.hbmMask);
            DestroyIcon(hicon);
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        // 负高度 = 自上而下，省得再翻一遍行
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let got = GetDIBits(
            dc,
            info.hbmColor,
            0,
            h as u32,
            buf.as_mut_ptr() as *mut _,
            &mut bi,
            DIB_RGB_COLORS,
        );
        DeleteDC(dc);
        DeleteObject(info.hbmColor);
        DeleteObject(info.hbmMask);
        DestroyIcon(hicon);
        if got == 0 {
            return None;
        }
        // GDI 给的是 BGRA，egui 要 RGBA
        for px in buf.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        Some(egui::ColorImage::from_rgba_unmultiplied(
            [w as usize, h as usize],
            &buf,
        ))
    }
}

struct PanelApp {
    store: Option<Store>,
    config: Config,
    /// 与 daemon 配置服务对齐的修订号（字段补丁的 base_rev）。
    config_rev: u64,
    view: View,
    /// 表情包条目（每次进页面重新扫目录）。
    emoji_items: Vec<clippin_core::emoji::Item>,
    /// 表情包纹理缓存，路径 → 纹理。
    emoji_tex: HashMap<std::path::PathBuf, egui::TextureHandle>,
    /// 表情页底部的一行状态。
    emoji_msg: Option<String>,
    /// 表情页的两个分组：0 = 内置 Emoji，1 = 收藏表情。
    emoji_tab: u8,
    /// 当前选中的表情（双击 / 回车直接粘贴，和其它剪贴板项一致）。
    emoji_pick: Option<EmojiPick>,
    /// 表情网格键盘导航光标下标。
    emoji_cursor: usize,
    settings: Option<settings::SettingsState>,
    focus: Option<isize>,
    query: String,
    filter: Filter,
    items: Vec<ClipItem>,
    has_more: bool,
    visible: Vec<usize>,
    selected: usize,
    /// 键盘移动选区后自动滚动使当前选中项居中可见。
    scroll_to_selected: bool,
    first_frame: bool,
    got_focus: bool,
    opened: std::time::Instant,
    /// 搜索框默认收起为顶栏图标，点击或按 /、Ctrl+F 展开。
    search_open: bool,
    focus_search: bool,
    /// 本帧搜索输入框是否真实持有焦点（绝不用全局 memory().focused() 误判按钮焦点）。
    search_focused: bool,
    error: Option<String>,
    toast: Option<(String, std::time::Instant)>,
    textures: HashMap<i64, Option<egui::TextureHandle>>,
    /// 当前已应用的主题/外观签名，用来判断设置页是否需要即时预览。
    look: String,
    /// 当前窗口是否已完成 Win32 圆角/分层属性初始化（首帧窗口未显现时下一帧自动补设）。
    window_dressed: bool,
    /// 剪贴板弹出动画基准物理位置 `(x, y)`，用于 170ms 上浮渐入动效。
    pop_in_anchor: Option<(i32, i32)>,
    /// 剪贴板弹出动画是否已收尾归位（收尾后 0 CPU 空闲）。
    pop_in_done: bool,
    /// 剪贴板自定义背景图缓存：(路径, 纹理)。
    bg_tex: Option<(String, Option<egui::TextureHandle>)>,
    /// 按本地自然日统计的每日截图顺序编号（item.id → 当日第 N 张，供「截图1、截图2…」显示）。
    daily_shot_numbers: HashMap<i64, usize>,
    /// 顶栏菜单弹出的位置；None = 关着。自己画不用 context_menu：
    /// 菜单要跨帧保持，且点击必须稳定落到按钮上。
    menu_at: Option<egui::Pos2>,
    /// 菜单是本帧刚被点开的：这一帧的 press 不该算「点到外面」
    menu_guard: bool,
    /// 列表 / 卡片。
    view_mode: ViewMode,
    /// 多选集合（按 id 存，刷新后不会错位）。
    picked: BTreeSet<i64>,
    /// Shift 连选的起点（`visible` 里的位置）。
    anchor: Option<usize>,
    /// 清除对话框。
    clear_open: bool,
    clear_range: ClearRange,
    clear_keep_pinned: bool,
    /// 点过一次「清除」后进入待确认状态（3 秒内再点才真删）。
    clear_armed: Option<std::time::Instant>,
    /// 上一次上报给 config 的窗口尺寸，用来判断要不要写盘。
    last_size: (f32, f32),
    size_dirty_at: Option<std::time::Instant>,
    /// 卡片上「⋯」弹出的行菜单：位置 + 条目 id。
    row_menu: Option<(egui::Pos2, i64)>,
    /// 右下角拖拽改尺寸：按下时的尺寸 + 指针位置。
    grip_from: Option<(f32, f32)>,
    grip_press: Option<egui::Pos2>,
    /// 非激活态顶栏拖拽窗口位置：`((窗口起点x, y), (光标物理起点x, y))`。
    titlebar_drag: Option<((i32, i32), (i32, i32))>,
    /// 软件图标（从 exe 资源里取 ID 1 的那张），顶栏和设置页都用它，不再用图标字体凑。
    app_icon: Option<egui::TextureHandle>,
    /// 当前鼠标悬停的可见行下标（用于悬浮放大预览）。
    hovered_pos: Option<usize>,
    /// Space 键切换的悬浮预览固定状态。
    quicklook_pinned: bool,
    /// 悬浮预览专用高清纹理缓存：(item_id, texture)，避免放大缩略图发糊。
    preview_tex: Option<(i64, egui::TextureHandle)>,
    /// 独立图片预览窗口状态（仅 `--view <path>` 模式使用）。
    viewer: Option<ImageViewerState>,
    /// 非激活态全局键鼠钩子（保留原输入框焦点的同时完整支持键盘操控与点外部收起）。
    hooks: Option<noactivate::PanelHooks>,
    /// 当前是否处于「不抢焦点（WS_EX_NOACTIVATE）」模式（展开搜索框时临时激活以支持输入法）。
    no_activate_mode: bool,
    /// `WS_EX_NOACTIVATE` 样式是否已落到可见主窗口上。
    no_activate_applied: bool,
    /// 表情页网格列数（用于非激活态键盘上下方向键逐行移动）。
    emoji_grid_cols: usize,
}

impl PanelApp {
    fn new(store: Option<Store>, focus: Option<isize>, config: Config, config_rev: u64) -> Self {
        // 只保留列表视图；card 仅为兼容旧配置字段而保留枚举，不再使用。
        let view_mode = ViewMode::List;
        let last_size = remembered_size(&config);
        // 搜索热键唤醒时（--search）直接展开搜索框并聚焦
        let search_mode = std::env::args().any(|a| a == "--search");
        // --emoji：直接开表情包页（给热键和调试用）
        let emoji_mode = std::env::args().any(|a| a == "--emoji");
        let mut app = Self {
            store,
            config,
            config_rev,
            view: View::History,
            emoji_items: Vec::new(),
            emoji_tex: HashMap::new(),
            emoji_msg: None,
            emoji_tab: 0,
            emoji_pick: None,
            emoji_cursor: 0,
            settings: None,
            focus,
            query: String::new(),
            filter: Filter::All,
            items: Vec::new(),
            has_more: false,
            visible: Vec::new(),
            selected: 0,
            scroll_to_selected: false,
            first_frame: true,
            got_focus: false,
            opened: std::time::Instant::now(),
            search_open: search_mode,
            focus_search: search_mode,
            search_focused: false,
            error: None,
            toast: None,
            textures: HashMap::new(),
            look: String::new(),
            window_dressed: false,
            pop_in_anchor: None,
            pop_in_done: false,
            bg_tex: None,
            daily_shot_numbers: HashMap::new(),
            menu_at: None,
            menu_guard: false,
            view_mode,
            picked: BTreeSet::new(),
            anchor: None,
            clear_open: false,
            clear_range: ClearRange::Day,
            clear_keep_pinned: true,
            clear_armed: None,
            last_size,
            size_dirty_at: None,
            row_menu: None,
            grip_from: None,
            grip_press: None,
            titlebar_drag: None,
            app_icon: None,
            hovered_pos: None,
            quicklook_pinned: false,
            preview_tex: None,
            viewer: None,
            hooks: None,
            no_activate_mode: !search_mode,
            no_activate_applied: false,
            emoji_grid_cols: 6,
        };
        if emoji_mode {
            app.filter = Filter::Emoji;
            app.emoji_items = clippin_core::emoji::list();
        }
        app.refresh();
        app
    }

    fn start_hooks(&mut self, ctx: &egui::Context) {
        let autohide = std::env::var_os("CLIPPIN_NO_AUTOHIDE").is_none();
        let custom = [
            self.config.key_paste.as_str(),
            self.config.key_copy.as_str(),
            self.config.key_pin.as_str(),
            self.config.key_delete.as_str(),
            self.config.key_close.as_str(),
        ];
        self.hooks = Some(noactivate::PanelHooks::start(
            ctx.clone(),
            self.no_activate_mode,
            autohide,
            &custom,
        ));
    }

    fn stop_hooks(&mut self) {
        if let Some(mut h) = self.hooks.take() {
            h.stop();
        }
    }

    fn enter_search_mode(&mut self, ctx: &egui::Context) {
        if self.filter == Filter::Emoji {
            self.filter = Filter::All;
            self.refresh();
        }
        self.search_open = true;
        self.focus_search = true;
        if self.no_activate_mode {
            self.no_activate_mode = false;
            self.no_activate_applied = false;
            if let Some(h) = &self.hooks {
                h.set_intercept_keys(false);
            }
            theme::activate_own_window();
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    fn leave_search_mode(&mut self) {
        self.search_open = false;
        self.search_focused = false;
        self.query.clear();
        self.selected = 0;
        self.refresh();
        self.no_activate_mode = true;
        self.no_activate_applied = theme::set_no_activate(true);
        if let Some(target) = self.focus {
            theme::restore_foreground_window(target);
        }
        if let Some(h) = &self.hooks {
            h.set_intercept_keys(true);
        }
    }

    /// 把低层键盘钩子收到的按键映射到剪贴板操作（在 WS_EX_NOACTIVATE 下不抢焦点也能全键盘操作）。
    #[allow(clippy::too_many_arguments)]
    fn handle_hooked_key(
        &mut self,
        ctx: &egui::Context,
        vk: u32,
        ctrl: bool,
        shift: bool,
        alt: bool,
        action: &mut Option<Action>,
        open_settings: &mut bool,
    ) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            VK_DELETE, VK_DOWN, VK_END, VK_F2, VK_HOME, VK_LEFT, VK_NEXT, VK_OEM_2,
            VK_OEM_COMMA, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
        };
        let matches_spec = |spec: &str, fallback: &str| -> bool {
            let ck = noactivate::parse_custom_key(spec)
                .or_else(|| noactivate::parse_custom_key(fallback));
            ck.is_some_and(|c| c.vk == vk && c.ctrl == ctrl && c.shift == shift && c.alt == alt)
        };

        // Tab / Shift+Tab 切换全部分类页签
        if vk == VK_TAB as u32 && !ctrl && !alt {
            self.cycle_filter(!shift);
            return;
        }
        // Ctrl+F / '/' 展开搜索框并激活输入
        if (ctrl && !shift && !alt && vk == 0x46) || (!ctrl && !shift && !alt && vk == VK_OEM_2 as u32)
        {
            self.enter_search_mode(ctx);
            return;
        }
        // Ctrl+, 打开设置
        if ctrl && !shift && !alt && vk == VK_OEM_COMMA as u32 {
            *open_settings = true;
            return;
        }
        // F2 直接启动区域截图
        if !ctrl && !shift && !alt && vk == VK_F2 as u32 {
            self.stop_hooks();
            let _ = clippin_core::ipc::call(&clippin_core::ipc::Request::StartCapture);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        // 关闭键（默认 Esc）
        if matches_spec(&self.config.key_close, "Esc") {
            if self.quicklook_pinned {
                self.quicklook_pinned = false;
            } else if self.menu_at.is_some() || self.row_menu.is_some() {
                self.menu_at = None;
                self.row_menu = None;
            } else if self.clear_open {
                self.clear_open = false;
                self.clear_armed = None;
            } else {
                self.stop_hooks();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }

        // 表情页网格导航与回车粘贴
        if self.filter == Filter::Emoji {
            if !ctrl && !shift && !alt && vk == VK_SPACE as u32 {
                self.emoji_tab = if self.emoji_tab == 0 { 1 } else { 0 };
                self.emoji_cursor = 0;
                self.sync_emoji_pick();
                return;
            }
            let total = if self.emoji_tab == 0 {
                BUILTIN_EMOJI.len()
            } else {
                self.emoji_items.len()
            };
            let cols = self.emoji_grid_cols.max(2);
            if total > 0 && !ctrl && !shift && !alt {
                let mut moved = false;
                if vk == VK_RIGHT as u32 {
                    self.emoji_cursor = (self.emoji_cursor + 1).min(total - 1);
                    moved = true;
                } else if vk == VK_LEFT as u32 {
                    self.emoji_cursor = self.emoji_cursor.saturating_sub(1);
                    moved = true;
                } else if vk == VK_DOWN as u32 {
                    self.emoji_cursor = (self.emoji_cursor + cols).min(total - 1);
                    moved = true;
                } else if vk == VK_UP as u32 {
                    self.emoji_cursor = self.emoji_cursor.saturating_sub(cols);
                    moved = true;
                }
                if moved {
                    self.sync_emoji_pick();
                    return;
                }
            }
            if matches_spec(&self.config.key_paste, "Enter") {
                match self.emoji_pick.clone() {
                    Some(EmojiPick::Text(t)) => *action = Some(Action::PasteEmojiText(t)),
                    Some(EmojiPick::Image(p)) => {
                        *action = Some(Action::PasteEmojiImage(p.to_string_lossy().into_owned()));
                    }
                    None => {}
                }
            }
            return;
        }

        // Space 开关悬浮放大预览
        if !ctrl
            && !shift
            && !alt
            && vk == VK_SPACE as u32
            && !self.config.preview_trigger.eq_ignore_ascii_case("off")
        {
            self.quicklook_pinned = !self.quicklook_pinned;
            return;
        }
        // 列表上下 / 翻页 / 左右切分类
        if !ctrl && !shift && !alt {
            if vk == VK_DOWN as u32 {
                self.move_selection(1);
                return;
            }
            if vk == VK_UP as u32 {
                self.move_selection(-1);
                return;
            }
            if vk == VK_NEXT as u32 {
                self.move_selection(6);
                return;
            }
            if vk == VK_PRIOR as u32 {
                self.move_selection(-6);
                return;
            }
            if vk == VK_HOME as u32 {
                self.selected = 0;
                self.scroll_to_selected = true;
                return;
            }
            if vk == VK_END as u32 {
                self.selected = self.visible.len().saturating_sub(1);
                self.scroll_to_selected = true;
                return;
            }
            if vk == VK_RIGHT as u32 {
                self.cycle_filter(true);
                return;
            }
            if vk == VK_LEFT as u32 {
                self.cycle_filter(false);
                return;
            }
        }
        // 数字键 1..9 或 Ctrl+1..9 快贴
        if !shift && !alt && (0x31..=0x39).contains(&vk) {
            *action = Some(Action::Paste((vk - 0x31) as usize));
            return;
        }
        // Ctrl+T 贴图 / Ctrl+O OCR
        if ctrl && !shift && !alt && vk == 0x54 {
            if let Some(item) = self.current().cloned() {
                if let Some(path) = item.blob_path.filter(|p| !p.is_empty()) {
                    *action = Some(Action::PinWindow(path));
                } else {
                    self.stop_hooks();
                    let _ = clippin_core::ipc::call(&clippin_core::ipc::Request::PinClipboard);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            return;
        }
        if ctrl && !shift && !alt && vk == 0x4F {
            if let Some(path) = self
                .current()
                .and_then(|it| it.blob_path.clone())
                .filter(|p| !p.is_empty())
            {
                *action = Some(Action::Ocr(path));
            }
            return;
        }
        if matches_spec(&self.config.key_paste, "Enter") || (!ctrl && !shift && !alt && vk == VK_RETURN as u32) {
            *action = Some(Action::Paste(self.selected));
        } else if matches_spec(&self.config.key_copy, "Ctrl+C") {
            *action = Some(Action::Copy(self.selected));
        } else if matches_spec(&self.config.key_delete, "Delete") || (!ctrl && !shift && !alt && vk == VK_DELETE as u32) {
            if !self.picked.is_empty() {
                *action = Some(Action::DeleteMany(self.picked.iter().copied().collect()));
            } else if let Some(item) = self.current() {
                *action = Some(Action::Delete(item.id));
            }
        } else if matches_spec(&self.config.key_pin, "Ctrl+P") {
            if let Some(item) = self.current() {
                *action = Some(Action::Pin(item.id));
            }
        }
    }

    fn open_settings(&mut self) {
        self.settings = Some(settings::SettingsState::new(&self.config, self.config_rev));
        self.view = View::Settings;
    }

    fn open_image_viewer(&mut self, path: String) {
        let file_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        self.viewer = Some(ImageViewerState {
            path,
            texture: None,
            nat_size: (0, 0),
            file_bytes,
            zoom: 1.0,
            fit: true,
            pan: egui::Vec2::ZERO,
            load_err: None,
        });
        self.view = View::ImageViewer;
    }

    /// 独立交互式图片查看器窗口（支持滚轮缩放、拖拽平移、1:1 / 适应窗口、复制、保存、贴图、OCR）。
    fn image_viewer_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.first_frame {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            theme::dress_window();
            theme::clamp_window_to_cursor_work_area(false);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let p = theme::current(ui);
        let root = ui.max_rect();
        ui.painter().rect_filled(root, 0.0, p.bg);
        ui.painter().rect_stroke(
            root,
            egui::CornerRadius::same(12),
            egui::Stroke::new(1.0, p.line),
            egui::StrokeKind::Inside,
        );

        let Some(mut st) = self.viewer.take() else {
            return;
        };

        // 首次进入解码原图（最高保留 4096px 保证高清看图）
        if st.texture.is_none() && st.load_err.is_none() {
            match std::fs::read(&st.path)
                .ok()
                .and_then(|raw| image::load_from_memory(&raw).ok())
            {
                Some(img) => {
                    st.nat_size = (img.width(), img.height());
                    let shown = if img.width() > 4096 || img.height() > 4096 {
                        img.thumbnail(4096, 4096)
                    } else {
                        img
                    };
                    let rgba = shown.to_rgba8();
                    let ci = egui::ColorImage::from_rgba_unmultiplied(
                        [rgba.width() as usize, rgba.height() as usize],
                        rgba.as_raw(),
                    );
                    st.texture = Some(ctx.load_texture(
                        format!("viewer:{}", st.path),
                        ci,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                None => {
                    st.load_err = Some(
                        tr(
                            "无法读取图片文件，可能已被删除或格式不受支持",
                            "Failed to read image file (deleted or unsupported format)",
                        )
                        .to_owned(),
                    );
                }
            }
        }

        let mut act: Option<Action> = None;
        let path_clone = st.path.clone();

        // 顶部工具栏
        egui::Panel::top("viewer-top")
            .frame(
                egui::Frame::new()
                    .fill(p.card)
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ui, |ui| {
                let drag = ui.interact(
                    ui.max_rect(),
                    ui.scope_id().with("viewer-drag"),
                    egui::Sense::click_and_drag(),
                );
                if drag.drag_started() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                ui.horizontal(|ui| {
                    ui.label(icons::bold_text(tr("图片预览", "Image Viewer"), 14.5, p.text));
                    if st.nat_size.0 > 0 {
                        let meta = format!(
                            "{} × {} · {}",
                            format_thousands(st.nat_size.0),
                            format_thousands(st.nat_size.1),
                            human_size(st.file_bytes as i64)
                        );
                        ui.label(egui::RichText::new(meta).size(12.0).color(p.weak));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::icon_button(ui, icons::X_LG, tr("关闭预览（Esc）", "Close (Esc)")).clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if icons::text_button(
                            ui,
                            clippin_ui_kit::IconId::Ocr.code(),
                            "OCR",
                            tr("识别图中文字", "Recognize text in image"),
                        )
                        .clicked()
                        {
                            act = Some(Action::Ocr(path_clone.clone()));
                        }
                        if icons::text_button(
                            ui,
                            clippin_ui_kit::IconId::PinWindow.code(),
                            tr("贴图", "Pin"),
                            tr("贴到桌面最上层", "Pin image on top of desktop"),
                        )
                        .clicked()
                        {
                            act = Some(Action::PinWindow(path_clone.clone()));
                        }
                        if icons::text_button(
                            ui,
                            icons::SAVE,
                            tr("保存", "Save"),
                            tr("另存为图片文件", "Save image as file"),
                        )
                        .clicked()
                        {
                            act = Some(Action::SaveAs(path_clone.clone()));
                        }
                        if icons::text_button(
                            ui,
                            icons::COPY,
                            tr("复制", "Copy"),
                            tr("复制原图到剪贴板", "Copy original image to clipboard"),
                        )
                        .clicked()
                        {
                            if let Ok(raw) = std::fs::read(&path_clone) {
                                if let Ok(img) = image::load_from_memory(&raw) {
                                    let mut bgra = img.to_rgba8().into_raw();
                                    for px in bgra.as_chunks_mut::<4>().0 {
                                        px.swap(0, 2);
                                    }
                                    if clippin_core::clipboard::write_image_bgra(
                                        &bgra,
                                        img.width(),
                                        img.height(),
                                    )
                                    .is_ok()
                                    {
                                        self.set_toast(tr("已复制原图到剪贴板", "Image copied to clipboard"));
                                    }
                                }
                            }
                        }
                    });
                });
            });

        // 底部缩放控制条
        egui::Panel::bottom("viewer-bottom")
            .frame(
                egui::Frame::new()
                    .fill(p.card)
                    .inner_margin(egui::Margin::symmetric(12, 6)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if icons::text_button(
                        ui,
                        icons::RELOAD,
                        tr("适应窗口", "Fit"),
                        tr("缩放至完整适配窗口", "Fit image to window"),
                    )
                    .clicked()
                    {
                        st.fit = true;
                        st.pan = egui::Vec2::ZERO;
                    }
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new(tr("1:1 原尺寸", "1:1 Actual")).color(p.text))
                                .fill(p.bg)
                                .stroke(egui::Stroke::new(1.0, p.line))
                                .corner_radius(6.0),
                        )
                        .clicked()
                    {
                        st.fit = false;
                        st.zoom = 1.0;
                        st.pan = egui::Vec2::ZERO;
                    }
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("−").color(p.text))
                                .fill(p.bg)
                                .stroke(egui::Stroke::new(1.0, p.line))
                                .min_size(egui::vec2(26.0, 24.0))
                                .corner_radius(6.0),
                        )
                        .clicked()
                    {
                        st.fit = false;
                        st.zoom = (st.zoom / 1.12).clamp(0.1, 8.0);
                    }
                    ui.label(
                        egui::RichText::new(format!("{:.0}%", st.zoom * 100.0))
                            .size(12.0)
                            .color(p.text),
                    );
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("+").color(p.text))
                                .fill(p.bg)
                                .stroke(egui::Stroke::new(1.0, p.line))
                                .min_size(egui::vec2(26.0, 24.0))
                                .corner_radius(6.0),
                        )
                        .clicked()
                    {
                        st.fit = false;
                        st.zoom = (st.zoom * 1.12).clamp(0.1, 8.0);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let msg = self
                            .toast
                            .as_ref()
                            .filter(|(_, t)| std::time::Instant::now() < *t)
                            .map(|(s, _)| format!("✓ {s}"))
                            .unwrap_or_else(|| {
                                tr(
                                    "滚轮缩放 · 拖拽平移 · 双击切换 1:1 / 适应",
                                    "Scroll to zoom · Drag to pan · Double-click 1:1 / Fit",
                                )
                                .to_owned()
                            });
                        ui.label(egui::RichText::new(msg).size(11.5).color(p.weak));
                    });
                });
            });

        // 中央图像舞台
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::same(10)))
            .show(ui, |ui| {
                let stage = ui.available_rect_before_wrap();
                let resp = ui.allocate_rect(stage, egui::Sense::click_and_drag());
                if let Some(err) = &st.load_err {
                    ui.painter().text(
                        stage.center(),
                        egui::Align2::CENTER_CENTER,
                        err,
                        egui::FontId::proportional(14.0),
                        p.danger,
                    );
                    return;
                }
                if let Some(tex) = &st.texture {
                    let nat = tex.resolution_vec2();
                    let fit_scale = ((stage.width() - 16.0).max(20.0) / nat.x.max(1.0))
                        .min((stage.height() - 16.0).max(20.0) / nat.y.max(1.0))
                        .min(1.0);
                    if st.fit {
                        st.zoom = fit_scale;
                    }
                    if resp.hovered() {
                        let factor = ui.input(|i| wheel_zoom_factor(&i.events));
                        if let Some(f) = factor {
                            st.fit = false;
                            st.zoom = (st.zoom * f).clamp(0.1, 8.0);
                        }
                    }
                    if resp.dragged() {
                        st.fit = false;
                        st.pan += resp.drag_delta();
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    }
                    if resp.double_clicked() {
                        if st.fit {
                            st.fit = false;
                            st.zoom = 1.0;
                            st.pan = egui::Vec2::ZERO;
                        } else {
                            st.fit = true;
                            st.pan = egui::Vec2::ZERO;
                        }
                    }
                    let dst = egui::Rect::from_center_size(stage.center() + st.pan, nat * st.zoom);
                    ui.painter().with_clip_rect(stage).rect_filled(
                        dst.expand(1.0),
                        4.0,
                        p.line,
                    );
                    ui.painter().with_clip_rect(stage).image(
                        tex.id(),
                        dst,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
            });

        self.viewer = Some(st);
        if let Some(a) = act {
            self.run_action(a, &ctx);
        }
    }

    /// 发送字段级配置补丁（daemon 是唯一写入者）；冲突时带快照合并重试一次。
    fn apply_config_patch(&mut self, patch: &str) -> bool {
        match send_config_patch(&mut self.config_rev, patch) {
            Ok(()) => true,
            Err(err) => {
                self.error = Some(format!("{}: {err}", tr("保存设置失败", "Failed to save settings")));
                false
            }
        }
    }

    fn toggle_view(&mut self) {
        match self.view {
            View::History => self.open_settings(),
            View::Settings | View::ImageViewer => {
                // 设置页是独立进程，返回历史就再拉一个面板出来
                if let Ok(exe) = std::env::current_exe() {
                    let _ = std::process::Command::new(exe).spawn();
                }
                self.view = View::History;
                self.settings = None;
                if let Some((cfg, rev)) = fetch_config_snapshot() {
                    self.config = cfg;
                    self.config_rev = rev;
                } else {
                    self.config = Config::load();
                }
                i18n::set_lang_str(&self.config.language);
                // 让主题/字号重新按落盘的配置应用一次
                self.look.clear();
                self.window_dressed = false;
                self.pop_in_anchor = None;
                self.pop_in_done = false;
                self.refresh();
                self.focus_search = false;
            }
        }
    }

    /// 设置页：普通窗口行为（不贴光标、不自动隐藏，保持 100% 清晰不透明，不受剪贴板透明度影响）。
    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.first_frame {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if let Some(state) = self.settings.as_mut() {
                settings::flush_before_close(state);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // 设置页只同步语言、主题模式、强调色与字号；剪贴板纯色背景与不透明度仅作用于剪贴板及设置内实时预览卡片。
        if let Some(state) = self.settings.as_ref() {
            i18n::set_lang_str(&state.draft.language);
            let mut settings_cfg = state.draft.clone();
            settings_cfg.panel_bg_color.clear();
            let sig = look_signature(&settings_cfg);
            if sig != self.look {
                theme::apply_look(&ctx, &settings_cfg);
                self.look = sig;
            }
        }

        // 设置页首帧补上圆角与工作区居中夹取，并始终保持 100% 清晰不透明
        if !self.window_dressed {
            if theme::set_window_alpha_byte(255) {
                self.window_dressed = true;
            }
            theme::clamp_window_to_cursor_work_area(false);
        }

        let p = theme::current(ui);
        let root = ui.max_rect();
        ui.painter().rect_filled(root, 0.0, p.bg);
        ui.painter().rect_stroke(
            root,
            egui::CornerRadius::same(12),
            egui::Stroke::new(1.0, p.line),
            egui::StrokeKind::Inside,
        );

        egui::Panel::top("settings-titlebar")
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::TRANSPARENT)
                    .inner_margin(egui::Margin {
                        left: 16,
                        right: 12,
                        top: 10,
                        bottom: 8,
                    }),
            )
            .show(ui, |ui| {
                let drag = ui.interact(
                    ui.max_rect(),
                    ui.scope_id().with("settings-drag"),
                    egui::Sense::click_and_drag(),
                );
                if drag.drag_started() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                ui.horizontal(|ui| {
                    if self.app_icon.is_none() {
                        if let Some(img) = load_app_icon(32) {
                            self.app_icon = Some(ui.ctx().load_texture(
                                "clippin-icon",
                                img,
                                egui::TextureOptions::LINEAR,
                            ));
                        }
                    }
                    match &self.app_icon {
                        Some(tex) => {
                            ui.add(egui::Image::new(tex).fit_to_exact_size(egui::vec2(20.0, 20.0)));
                        }
                        None => {
                            let (mark, _) = ui
                                .allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
                            brand_mark(ui, mark, &p);
                        }
                    }
                    ui.add_space(4.0);
                    ui.label(icons::bold_text(tr("ClipPin 设置", "ClipPin Settings"), 15.0, p.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::icon_button(ui, icons::X_LG, tr("关闭设置（Esc）", "Close Settings (Esc)")).clicked() {
                            if let Some(state) = self.settings.as_mut() {
                                settings::flush_before_close(state);
                            }
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if icons::text_button(
                            ui,
                            icons::ARROW_LEFT,
                            tr("返回历史", "History"),
                            tr("回到剪贴板历史", "Back to clipboard history"),
                        )
                        .clicked()
                        {
                            self.toggle_view();
                        }
                    });
                });
                ui.add_space(6.0);
                let (line, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 1.0),
                    egui::Sense::hover(),
                );
                ui.painter().rect_filled(line, 0.0, p.line);
            });

        // 把状态取出来用，避免闭包里同时借 self 和 self.settings。
        let Some(mut state) = self.settings.take() else {
            return;
        };

        // 底栏只在有话说时出现（改动是即时生效的，没有「保存」按钮了）。
        if let Some((text, ok)) = state.status.clone() {
            let color = if ok {
                egui::Color32::from_rgb(16, 124, 65)
            } else {
                egui::Color32::from_rgb(196, 60, 60)
            };
            let icon = if ok { icons::CHECK_CIRCLE } else { icons::WARN };
            egui::Panel::bottom("settings-actions")
                .frame(
                    egui::Frame::new()
                        .fill(egui::Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::symmetric(12, 6)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(icons::colored_job(icon, &text, 12.0, color));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(tr(
                                    "改动即时生效，无需保存",
                                    "Changes apply automatically",
                                ))
                                .small()
                                .color(ui.visuals().weak_text_color()),
                            );
                        });
                    });
                });
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::TRANSPARENT)
                    .inner_margin(egui::Margin {
                        left: 14,
                        right: 14,
                        top: 8,
                        bottom: 10,
                    }),
            )
            .show(ui, |ui| {
                settings::show(ui, &mut state);
            });

        self.settings = Some(state);
    }

    fn refresh(&mut self) {
        let Some(store) = self.store.as_ref() else {
            self.error = Some(tr("打不开数据库，先启动 daemon", "Cannot open database; start ClipPin daemon first").to_owned());
            return;
        };
        // 类型/置顶过滤下推到 SQL，再分页取，避免“先取最新 300 条再在内存里筛”。
        let (kinds, pinned_only, empty) = self.filter.query_plan();
        if empty {
            self.items.clear();
            self.has_more = false;
            self.apply_filter();
            return;
        }
        match store.search_page(
            &self.query,
            kinds.as_deref(),
            pinned_only,
            PAGE_LIMIT + 1,
            0,
        ) {
            Ok(mut items) => {
                self.has_more = items.len() > PAGE_LIMIT;
                items.truncate(PAGE_LIMIT);
                self.items = items;
                self.error = None;
            }
            Err(err) => {
                self.error = Some(format!("{}: {err}", tr("查询失败", "Query failed")));
            }
        }
        // 从数据库独立统计每日图片顺序编号，保证筛选或搜索时「截图1、截图2」编号稳定不变
        if let Ok(all_imgs) = store.search_page("", Some(&[ItemKind::Image]), false, 1000, 0) {
            self.daily_shot_numbers = compute_daily_shot_numbers(&all_imgs);
        } else {
            self.daily_shot_numbers = compute_daily_shot_numbers(&self.items);
        }
        self.apply_filter();
    }

    /// 加载下一页（按需追加，不一次性把整库捞进内存）。
    fn load_more(&mut self) {
        if !self.has_more {
            return;
        }
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let (kinds, pinned_only, empty) = self.filter.query_plan();
        if empty {
            return;
        }
        let offset = self.items.len();
        match store.search_page(
            &self.query,
            kinds.as_deref(),
            pinned_only,
            PAGE_LIMIT + 1,
            offset,
        ) {
            Ok(mut more) => {
                self.has_more = more.len() > PAGE_LIMIT;
                more.truncate(PAGE_LIMIT);
                // 新写入可能导致偏移漂移：按 id 去重后再追加。
                let existing: BTreeSet<i64> = self.items.iter().map(|i| i.id).collect();
                self.items
                    .extend(more.into_iter().filter(|i| !existing.contains(&i.id)));
                self.apply_filter();
            }
            Err(err) => {
                self.error = Some(format!("{}: {err}", tr("查询失败", "Query failed")));
            }
        }
    }

    fn apply_filter(&mut self) {
        // 过滤已在查询层完成，这里只维护可见索引与选中项。
        self.visible = (0..self.items.len()).collect();
        if self.selected >= self.visible.len() {
            self.selected = self.visible.len().saturating_sub(1);
        }
    }

    fn current(&self) -> Option<&ClipItem> {
        self.visible.get(self.selected).map(|&i| &self.items[i])
    }

    fn move_selection(&mut self, delta: isize) {
        if self.visible.is_empty() {
            return;
        }
        let max = self.visible.len() as isize - 1;
        let next = (self.selected as isize + delta).clamp(0, max);
        self.selected = next as usize;
        self.scroll_to_selected = true;
        // 接近当前页尾部时预加载下一页。
        if delta > 0 && self.has_more && self.visible.len() - self.selected <= 5 {
            self.load_more();
        }
    }

    fn cycle_filter(&mut self, forward: bool) {
        self.filter = next_filter_tab(self.filter, forward);
        self.selected = 0;
        self.scroll_to_selected = true;
        if self.filter == Filter::Emoji {
            if self.emoji_items.is_empty() {
                self.emoji_items = clippin_core::emoji::list();
            }
            self.emoji_cursor = 0;
            self.sync_emoji_pick();
        } else {
            self.refresh();
        }
    }

    fn sync_emoji_pick(&mut self) {
        if self.emoji_tab == 0 {
            if let Some(&e) = BUILTIN_EMOJI.get(self.emoji_cursor) {
                self.emoji_pick = Some(EmojiPick::Text(e.to_owned()));
            }
        } else if let Some(item) = self.emoji_items.get(self.emoji_cursor) {
            self.emoji_pick = Some(EmojiPick::Image(item.path.clone()));
        } else {
            self.emoji_pick = None;
        }
    }

    fn set_toast(&mut self, text: impl Into<String>) {
        self.toast = Some((
            text.into(),
            std::time::Instant::now() + std::time::Duration::from_millis(1600),
        ));
    }

    /// 图片条目的缩略图纹理，按 id 缓存。
    fn texture_for(&mut self, ctx: &egui::Context, item: &ClipItem) -> Option<egui::TextureHandle> {
        if let Some(cached) = self.textures.get(&item.id) {
            return cached.clone();
        }
        let texture = item
            .blob_path
            .as_deref()
            .and_then(|path| load_texture(ctx, path));
        self.textures.insert(item.id, texture.clone());
        texture
    }

    /// 悬浮放大预览专用高清纹理（最长边 1280px，按单条缓存，切条目自动替换，不占常驻内存）。
    fn preview_texture_for(
        &mut self,
        ctx: &egui::Context,
        item: &ClipItem,
    ) -> Option<egui::TextureHandle> {
        if let Some((id, tex)) = &self.preview_tex {
            if *id == item.id {
                return Some(tex.clone());
            }
        }
        let path = item.blob_path.as_deref()?;
        let tex = load_preview_texture(ctx, path).or_else(|| self.texture_for(ctx, item))?;
        self.preview_tex = Some((item.id, tex.clone()));
        Some(tex)
    }

    /// 写剪贴板、校验并恢复原窗口后粘贴；目标变化/恢复失败只复制并提示手动粘贴。
    fn paste(&mut self, index: usize, ctx: &egui::Context) {
        let Some(&item_index) = self.visible.get(index) else {
            return;
        };
        let item = self.items[item_index].clone();
        let target = self.focus.unwrap_or(0);
        // 粘贴前先卸掉低层钩子，避免干扰系统按键发送
        self.stop_hooks();
        let mut writer = paste::SystemClipboard;
        let mut echo = paste::SystemEcho;
        let mut focus = paste::SystemFocus;
        match paste::paste_item(&mut writer, &mut echo, &mut focus, target, &item) {
            paste::PasteOutcome::Pasted => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            paste::PasteOutcome::CopiedOnly => {
                self.start_hooks(ctx);
                self.set_toast(tr("已复制，请手动粘贴", "Copied; paste manually"));
            }
            paste::PasteOutcome::Failed(err) => {
                self.start_hooks(ctx);
                self.error = Some(format!("{}: {err}", tr("写入剪贴板失败", "Clipboard write failed")));
            }
        }
    }

    /// 图片条目的「识别文字」：把历史图库里的图片交给独立 OCR 窗口（只读路径）。
    fn open_ocr(&mut self, path: &str) {
        if path.trim().is_empty() {
            self.error = Some(tr("图片路径丢失", "Image path missing").to_owned());
            return;
        }
        let exe = clippin_core::paths::sibling_exe("clippin-ocr");
        if !exe.exists() {
            self.error = Some(tr("找不到 clippin-ocr.exe", "clippin-ocr.exe not found").to_owned());
            return;
        }
        match std::process::Command::new(exe).arg(path).spawn() {
            Ok(_) => self.set_toast(tr("已打开文字识别", "Opened OCR")),
            Err(err) => self.error = Some(format!("{}: {err}", tr("打开识别窗口失败", "Failed to open OCR"))),
        }
    }

    /// 图片条目「另存为」：系统保存对话框，按扩展名写 PNG/JPG。
    fn save_image_as(&mut self, path: &str) {
        let src = std::path::Path::new(path);
        let Some(target) = pick_save_path(src) else {
            return;
        };
        let result: std::result::Result<(), String> = if target
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"))
            .unwrap_or(false)
        {
            image::open(src)
                .map_err(|e| e.to_string())
                .and_then(|img| img.to_rgb8().save(&target).map_err(|e| e.to_string()))
        } else {
            std::fs::copy(src, &target)
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        match result {
            Ok(()) => self.set_toast(tr("已另存为文件", "Saved image")),
            Err(err) => self.error = Some(format!("{}: {err}", tr("另存为失败", "Save As failed"))),
        }
    }

    /// 图片条目「收藏到表情包」：走核心的 import_path（自动压缩/统一 PNG）。
    fn collect_emoji(&mut self, path: &str) {
        let max = self.config.emoji_max_px;
        match clippin_core::emoji::import_path(std::path::Path::new(path), max) {
            Ok(_) => {
                self.emoji_items = clippin_core::emoji::list();
                self.set_toast(tr("已收藏到表情包", "Saved to Emoji Pack"));
            }
            Err(err) => self.error = Some(format!("{}: {err}", tr("收藏失败", "Save failed"))),
        }
    }

    /// 表情像剪贴板其它项一样：双击/回车写进输入框的目标窗口。
    fn paste_emoji_content(&mut self, content: paste::EmojiContent<'_>) {
        let target = self.focus.unwrap_or(0);
        let mut writer = paste::SystemClipboard;
        let mut focus = paste::SystemFocus;
        match paste::paste_emoji(&mut writer, &mut focus, target, content) {
            paste::PasteOutcome::Pasted => {
                self.set_toast(tr("已粘贴表情", "Emoji pasted"));
            }
            paste::PasteOutcome::CopiedOnly => {
                self.set_toast(tr("已复制表情，请手动粘贴", "Emoji copied; paste manually"));
            }
            paste::PasteOutcome::Failed(err) => {
                self.error = Some(format!("{}: {err}", tr("粘贴表情失败", "Paste emoji failed")));
            }
        }
    }

    fn run_action(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            Action::Pin(id) => match ipc_mut(clippin_core::ipc::Request::TogglePin(id)) {
                Ok(()) => {
                    self.refresh();
                    self.set_toast(tr("置顶状态已更新", "Pin state updated"));
                }
                Err(err) => self.error = Some(format!("{}: {err}", tr("置顶失败", "Pin failed"))),
            },
            Action::Delete(id) => match ipc_mut(clippin_core::ipc::Request::Delete(id)) {
                Ok(()) => {
                    self.refresh();
                    self.set_toast(tr("已删除", "Deleted"));
                }
                Err(err) => self.error = Some(format!("{}: {err}", tr("删除失败", "Delete failed"))),
            },
            Action::Paste(index) => self.paste(index, ctx),
            Action::Copy(index) => self.copy_only(index),
            Action::CopyPath(index) => self.copy_path(index),
            Action::Ocr(path) => self.open_ocr(&path),
            Action::SaveAs(path) => self.save_image_as(&path),
            Action::PinWindow(path) => self.open_pin_window(&path, ctx),
            Action::ViewImage(path) => self.spawn_image_viewer(&path),
            Action::CollectEmoji(path) => self.collect_emoji(&path),
            Action::PasteEmojiText(text) => self.paste_emoji_content(paste::EmojiContent::Text(&text)),
            Action::PasteEmojiImage(path) => {
                self.paste_emoji_content(paste::EmojiContent::Image(&path))
            }
            Action::DeleteMany(ids) => {
                match ipc_mut(clippin_core::ipc::Request::DeleteMany { ids: ids.clone() }) {
                    Ok(()) => {
                        self.picked.clear();
                        self.refresh();
                        self.set_toast(if is_en() {
                            format!("Deleted {} items", ids.len())
                        } else {
                            format!("已删除 {} 条", ids.len())
                        });
                    }
                    Err(err) => self.error = Some(format!("{}: {err}", tr("批量删除失败", "Batch delete failed"))),
                }
            }
        }
    }

    /// 独立进程打开交互式图片预览窗口（不随剪贴板面板关闭，支持缩放/拖动/复制/保存/贴图/OCR）。
    fn spawn_image_viewer(&mut self, path: &str) {
        if path.trim().is_empty() {
            self.error = Some(tr("图片路径丢失", "Image path missing").to_owned());
            return;
        }
        if let Ok(exe) = std::env::current_exe() {
            match std::process::Command::new(exe)
                .arg("--view")
                .arg(path)
                .spawn()
            {
                Ok(_) => self.set_toast(tr("已打开图片预览窗口", "Opened image viewer")),
                Err(err) => self.error = Some(format!("{}: {err}", tr("打开看图窗口失败", "Failed to open viewer"))),
            }
        }
    }

    /// 图片条目直接贴到桌面最上层（clippin-pin）。
    fn open_pin_window(&mut self, path: &str, ctx: &egui::Context) {
        let exe = clippin_core::paths::sibling_exe("clippin-pin");
        if !exe.exists() {
            self.error = Some(tr("找不到 clippin-pin.exe", "clippin-pin.exe not found").to_owned());
            return;
        }
        match std::process::Command::new(exe).arg(path).spawn() {
            Ok(_) => {
                self.set_toast(tr("已贴到屏幕", "Pinned to screen"));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(err) => self.error = Some(format!("{}: {err}", tr("贴图启动失败", "Failed to launch pin"))),
        }
    }

    /// 只写剪贴板，不关面板、不发粘贴键。
    fn copy_only(&mut self, index: usize) {
        let Some(&item_index) = self.visible.get(index) else {
            return;
        };
        let item = self.items[item_index].clone();
        let mut writer = paste::SystemClipboard;
        let mut echo = paste::SystemEcho;
        match paste::copy_item(&mut writer, &mut echo, &item) {
            paste::CopyOutcome::Copied => self.set_toast(tr("已复制到剪贴板", "Copied to clipboard")),
            paste::CopyOutcome::Failed(err) => {
                self.error = Some(format!("{}: {err}", tr("写入剪贴板失败", "Clipboard write failed")));
            }
        }
    }

    /// 文件条目专用：只复制路径文本。
    fn copy_path(&mut self, index: usize) {
        let Some(&item_index) = self.visible.get(index) else {
            return;
        };
        let item = self.items[item_index].clone();
        let mut writer = paste::SystemClipboard;
        let mut echo = paste::SystemEcho;
        match paste::copy_path_item(&mut writer, &mut echo, &item) {
            paste::CopyOutcome::Copied => self.set_toast(tr("已复制路径", "Path copied")),
            paste::CopyOutcome::Failed(err) => {
                self.error = Some(format!("{}: {err}", tr("复制路径失败", "Failed to copy path")));
            }
        }
    }
}

impl eframe::App for PanelApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // 窗口本身不透明（透明度由 SetLayeredWindowAttributes 统一给），
        // 所以这里必须给实色，否则半透明底会跟清屏的黑混成灰黑。
        let c = theme::palette_for(&self.config).bg;
        let [r, g, b, _] = c.to_array();
        [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        if self.view == View::Settings {
            self.settings_ui(ui);
            self.first_frame = false;
            return;
        }
        if self.view == View::ImageViewer {
            self.image_viewer_ui(ui);
            self.first_frame = false;
            return;
        }
        // 从设置页回来时，把主题/配色/字号重新落到面板上。
        let sig = look_signature(&self.config);
        if self.look != sig {
            theme::apply_look(&ctx, &self.config);
            self.look = sig;
        }

        if self.first_frame {
            if self.no_activate_mode {
                // 不抢焦点模式：绝不主动 Focus，并立刻锁定 WS_EX_NOACTIVATE，保持原输入框光标不消失
                self.no_activate_applied = theme::set_no_activate(true);
            } else {
                // --search 等显式输入模式才主动要焦点
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            theme::clamp_window_to_cursor_work_area(true);
            self.pop_in_anchor = theme::current_window_pos();
        } else if self.no_activate_mode && !self.no_activate_applied {
            self.no_activate_applied = theme::set_no_activate(true);
        }

        // 剪贴板弹出动画 + 窗口不透明度（仅作用于剪贴板面板；自动重试确保命中可见主窗口）
        let target_alpha = theme::opacity_pct_to_alpha(self.config.panel_opacity);
        if !self.pop_in_done {
            if !self.config.panel_animations {
                if theme::set_window_alpha_byte(target_alpha) {
                    self.window_dressed = true;
                    self.pop_in_done = true;
                } else {
                    ctx.request_repaint();
                }
            } else {
                if self.pop_in_anchor.is_none() {
                    theme::clamp_window_to_cursor_work_area(true);
                    self.pop_in_anchor = theme::current_window_pos();
                }
                let elapsed = self.opened.elapsed().as_secs_f32();
                let t = (elapsed / 0.17).clamp(0.0, 1.0);
                let eased = ease_out_cubic(t);
                let alpha = (28.0 + (target_alpha as f32 - 28.0) * eased)
                    .round()
                    .clamp(0.0, target_alpha as f32) as u8;
                let ok = theme::set_window_alpha_byte(alpha);
                if let Some((ax, ay)) = self.pop_in_anchor {
                    let dy = ((1.0 - eased) * 10.0).round() as i32;
                    theme::set_window_top_pos(ax, ay + dy);
                }
                if ok && t >= 1.0 {
                    let _ = theme::set_window_alpha_byte(target_alpha);
                    if let Some((ax, ay)) = self.pop_in_anchor {
                        theme::set_window_top_pos(ax, ay);
                    }
                    self.window_dressed = true;
                    self.pop_in_done = true;
                } else {
                    ctx.request_repaint();
                }
            }
        } else if !self.window_dressed && theme::set_window_alpha_byte(target_alpha) {
            self.window_dressed = true;
        }

        // 非激活态顶栏平滑拖动：直接按 Win32 物理坐标同步 SetWindowPos（不激活窗口、不丢原输入框焦点）
        if let Some(((wx0, wy0), (cx0, cy0))) = self.titlebar_drag {
            if theme::left_mouse_down() {
                if let Some((cx, cy)) = theme::cursor_screen_pos() {
                    theme::set_window_top_pos(wx0 + (cx - cx0), wy0 + (cy - cy0));
                }
                ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                ctx.request_repaint();
            } else {
                self.titlebar_drag = None;
            }
        }

        let mut action: Option<Action> = None;
        let mut open_settings = false;

        // 失焦/点外部即隐藏：
        // - 非激活态（默认）：点击面板外部立即收起，或用户 Alt+Tab 切走前台应用时自动收起；
        // - 激活态（搜索框展开）：保留原有的失焦收起逻辑。
        // 调试/截图时可设 CLIPPIN_NO_AUTOHIDE=1 关掉这个行为。
        let autohide = std::env::var_os("CLIPPIN_NO_AUTOHIDE").is_none();
        let hooked_events = self
            .hooks
            .as_ref()
            .map(|h| h.drain())
            .unwrap_or_default();
        for ev in hooked_events {
            match ev {
                noactivate::HookEvent::OutsideClick => {
                    if autohide && !self.clear_open && self.titlebar_drag.is_none() {
                        self.stop_hooks();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        return;
                    }
                }
                noactivate::HookEvent::Key {
                    vk,
                    ctrl,
                    shift,
                    alt,
                } => {
                    if self.no_activate_mode {
                        self.handle_hooked_key(
                            &ctx,
                            vk,
                            ctrl,
                            shift,
                            alt,
                            &mut action,
                            &mut open_settings,
                        );
                    }
                }
            }
        }

        if autohide {
            if self.no_activate_mode {
                if let Some(orig) = self.focus.filter(|&h| h != 0) {
                    if self.opened.elapsed().as_millis() > 400 {
                        let fg = unsafe {
                            windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow()
                                as isize
                        };
                        let own = theme::own_window_hwnd();
                        if fg != 0 && fg != orig && fg != own {
                            self.stop_hooks();
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            return;
                        }
                    }
                }
            } else if let Some(focused) = ctx.input(|i| i.viewport().focused) {
                if focused {
                    self.got_focus = true;
                } else if self.got_focus && self.opened.elapsed().as_millis() > 300 {
                    self.stop_hooks();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
            }
        }

        // 尺寸记忆：拖完窗口停手半秒才写盘，拖的过程中不反复落配置。
        self.track_size(&ctx);
        if let Some(at) = self.size_dirty_at {
            if std::time::Instant::now() >= at {
                self.size_dirty_at = None;
                self.config.panel_w = self.last_size.0.clamp(PANEL_MIN_W, PANEL_MAX_W);
                self.config.panel_h = self.last_size.1.clamp(PANEL_MIN_H, PANEL_MAX_H);
                // 只提交自己的两个字段，绝不覆盖整份过时配置快照。
                let patch = format!(
                    "panel_w = {:.1}\npanel_h = {:.1}\n",
                    self.config.panel_w, self.config.panel_h
                );
                self.apply_config_patch(&patch);
            }
        }

        // ---------------------------------------------------------------- 全键盘无鼠标操控
        // 必须在绘制控件前先消费 Tab / Shift+Tab，彻底防止 egui 内部焦点遍历劫持第二次 Tab！
        let tab_prev = ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab));
        let tab_next = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
        if tab_next {
            self.cycle_filter(true);
        } else if tab_prev {
            self.cycle_filter(false);
        }

        // Ctrl+F / '/' 随时一键展开并聚焦搜索框
        let open_search_key = ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::CTRL, egui::Key::F)
                || (!self.search_focused && i.consume_key(egui::Modifiers::NONE, egui::Key::Slash))
        });
        if open_search_key {
            self.enter_search_mode(&ctx);
        }

        // Ctrl+, 打开设置；F2 直接开始区域截图
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::Comma)) {
            open_settings = true;
        }
        if !self.search_focused && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F2)) {
            let _ = clippin_core::ipc::call(&clippin_core::ipc::Request::StartCapture);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // 搜索框聚焦时仍允许 ↑↓ 选条目、Enter 直接粘贴、Esc 收起搜索（纯键盘无缝衔接）
        if self.search_focused && self.filter != Filter::Emoji {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                self.move_selection(1);
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                self.move_selection(-1);
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                action = Some(Action::Paste(self.selected));
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                self.leave_search_mode();
            }
        }

        // 非搜索输入态：完整键盘操控（覆盖全部 6 个页签，含表情页网格方向键与 Space 切换）
        if !self.search_focused {
            let b_close = keys::parse(&self.config.key_close).or_else(|| keys::parse("Esc"));
            if b_close.is_some_and(|b| keys::pressed(&ctx, &b)) {
                if self.quicklook_pinned {
                    self.quicklook_pinned = false;
                } else if self.menu_at.is_some() || self.row_menu.is_some() {
                    self.menu_at = None;
                    self.row_menu = None;
                } else if self.search_open {
                    self.leave_search_mode();
                } else {
                    self.stop_hooks();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            } else if self.filter != Filter::Emoji {
                // Space 开关悬浮放大预览（当预览未设为关闭时可用）
                if !self.config.preview_trigger.eq_ignore_ascii_case("off")
                    && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space))
                {
                    self.quicklook_pinned = !self.quicklook_pinned;
                }
                let b_paste = keys::parse(&self.config.key_paste).or_else(|| keys::parse("Enter"));
                let b_copy = keys::parse(&self.config.key_copy).or_else(|| keys::parse("Ctrl+C"));
                let b_pin = keys::parse(&self.config.key_pin).or_else(|| keys::parse("Ctrl+P"));
                let b_delete =
                    keys::parse(&self.config.key_delete).or_else(|| keys::parse("Delete"));

                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                    self.move_selection(1);
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                    self.move_selection(-1);
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::PageDown)) {
                    self.move_selection(6);
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::PageUp)) {
                    self.move_selection(-6);
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Home)) {
                    self.selected = 0;
                    self.scroll_to_selected = true;
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::End)) {
                    self.selected = self.visible.len().saturating_sub(1);
                    self.scroll_to_selected = true;
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)) {
                    self.cycle_filter(true);
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)) {
                    self.cycle_filter(false);
                }
                // 数字键 1..9 或 Ctrl+1..9 直接粘贴第 n 条
                for n in 1..=9usize {
                    let key = match n {
                        1 => egui::Key::Num1,
                        2 => egui::Key::Num2,
                        3 => egui::Key::Num3,
                        4 => egui::Key::Num4,
                        5 => egui::Key::Num5,
                        6 => egui::Key::Num6,
                        7 => egui::Key::Num7,
                        8 => egui::Key::Num8,
                        _ => egui::Key::Num9,
                    };
                    if ctx.input(|i| (i.modifiers.ctrl || i.modifiers.is_none()) && i.key_pressed(key))
                    {
                        action = Some(Action::Paste(n - 1));
                    }
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::T)) {
                    if let Some(item) = self.current().cloned() {
                        if let Some(path) = item.blob_path.filter(|p| !p.is_empty()) {
                            action = Some(Action::PinWindow(path));
                        } else {
                            let _ = clippin_core::ipc::call(
                                &clippin_core::ipc::Request::PinClipboard,
                            );
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                }
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::O)) {
                    if let Some(path) = self
                        .current()
                        .and_then(|it| it.blob_path.clone())
                        .filter(|p| !p.is_empty())
                    {
                        action = Some(Action::Ocr(path));
                    }
                }
                if b_paste.is_some_and(|b| keys::pressed(&ctx, &b)) {
                    action = Some(Action::Paste(self.selected));
                }
                if b_copy.is_some_and(|b| keys::pressed(&ctx, &b)) {
                    action = Some(Action::Copy(self.selected));
                }
                if b_delete.is_some_and(|b| keys::pressed(&ctx, &b)) {
                    if !self.picked.is_empty() {
                        action = Some(Action::DeleteMany(self.picked.iter().copied().collect()));
                    } else if let Some(item) = self.current() {
                        action = Some(Action::Delete(item.id));
                    }
                }
                if b_pin.is_some_and(|b| keys::pressed(&ctx, &b)) {
                    if let Some(item) = self.current() {
                        action = Some(Action::Pin(item.id));
                    }
                }
            }
        }

        let p = theme::current(ui);
        // 历史面板主体：底色 + 可选自定义图片背景（叠加自动可读性磨砂层）+ Fluent 双层高光细框
        let root = ui.max_rect();
        ui.painter().rect_filled(root, 0.0, p.card);
        let has_bg_img = self.paint_panel_wallpaper(ui, root, &p);
        ui.painter().rect_stroke(
            root.shrink(1.0),
            egui::CornerRadius::same(11),
            egui::Stroke::new(
                1.0,
                if p.dark {
                    egui::Color32::from_rgba_unmultiplied(255, 255, 255, 18)
                } else {
                    egui::Color32::from_rgba_unmultiplied(255, 255, 255, 120)
                },
            ),
            egui::StrokeKind::Inside,
        );
        ui.painter().rect_stroke(
            root,
            egui::CornerRadius::same(12),
            egui::Stroke::new(1.0, p.line),
            egui::StrokeKind::Inside,
        );

        // ---------------------------------------------------------------- 紧凑顶栏
        // 品牌在左，搜索图标 / 截图 / 贴图 / 更多贴右；整行可拖动窗口。
        egui::Panel::top("titlebar")
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::TRANSPARENT)
                    .inner_margin(egui::Margin {
                        left: 12,
                        right: 10,
                        top: 8,
                        bottom: 2,
                    }),
            )
            .show(ui, |ui| {
                let bar = ui.interact(
                    ui.max_rect(),
                    ui.scope_id().with("titlebar-hit"),
                    egui::Sense::click_and_drag(),
                );
                if bar.drag_started() {
                    if self.no_activate_mode {
                        if let (Some(win_pos), Some(cur_pos)) =
                            (theme::current_window_pos(), theme::cursor_screen_pos())
                        {
                            self.pop_in_done = true;
                            self.titlebar_drag = Some((win_pos, cur_pos));
                        }
                    } else {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    }
                } else if bar.hovered() && self.titlebar_drag.is_none() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
                if bar.secondary_clicked() {
                    if let Some(pos) = ui.ctx().input(|i| i.pointer.latest_pos()) {
                        self.menu_at = Some(pos + egui::vec2(4.0, 6.0));
                        self.menu_guard = true;
                    }
                }

                ui.horizontal(|ui| {
                    // 品牌标记：24×24 主色圆角方块 + 白色扫描框里的 C
                    let (mark, _) =
                        ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::hover());
                    brand_mark(ui, mark, &p);
                    ui.add_space(5.0);
                    ui.label(icons::bold_text("ClipPin", 14.5, p.text));
                    if self.filter != Filter::Emoji && !self.visible.is_empty() {
                        egui::Frame::new()
                            .fill(p.bg)
                            .stroke(egui::Stroke::new(1.0, p.line))
                            .corner_radius(5)
                            .inner_margin(egui::Margin::symmetric(5, 1))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(format!("{}", self.visible.len()))
                                        .size(10.5)
                                        .color(p.weak),
                                );
                            });
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 1.0;
                        let more = icons::icon_button(
                            ui,
                            icons::THREE_DOTS,
                            tr("更多操作与设置（Ctrl+,）", "More & Settings (Ctrl+,)"),
                        );
                        if more.clicked() {
                            let x = (more.rect.right() - MENU_W - 12.0).max(10.0);
                            self.menu_at = Some(egui::pos2(x, more.rect.bottom() + 4.0));
                            self.menu_guard = true;
                        }
                        if icons::icon_button(
                            ui,
                            clippin_ui_kit::IconId::PinWindow.code(),
                            tr("贴图到屏幕（Ctrl+T）", "Pin Clipboard to Screen (Ctrl+T)"),
                        )
                        .clicked()
                        {
                            let _ = clippin_core::ipc::call(
                                &clippin_core::ipc::Request::PinClipboard,
                            );
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if icons::icon_button(
                            ui,
                            icons::CROP,
                            tr("开始区域截图（F2）", "Capture Screenshot (F2)"),
                        )
                        .clicked()
                        {
                            let _ = clippin_core::ipc::call(&clippin_core::ipc::Request::StartCapture);
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        // 搜索：默认收成小图标，点击或按 / / Ctrl+F 展开搜索框
                        let search_icon = if self.search_open {
                            icons::X_LG
                        } else {
                            icons::SEARCH
                        };
                        let search_tip = if self.search_open {
                            tr("收起搜索（Esc）", "Close Search (Esc)")
                        } else {
                            tr("搜索历史（/ 或 Ctrl+F）", "Search History (/ or Ctrl+F)")
                        };
                        if icons::icon_button(ui, search_icon, search_tip).clicked() {
                            if !self.search_open {
                                self.enter_search_mode(&ctx);
                            } else {
                                self.leave_search_mode();
                            }
                        }
                    });
                });
            });

        // ---------------------------------------------------------------- 紧凑分段筛选条 + 按需展开搜索框
        self.search_focused = false;
        egui::Panel::top("filter")
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::TRANSPARENT)
                    .inner_margin(egui::Margin {
                        left: 10,
                        right: 10,
                        top: 2,
                        bottom: 0,
                    }),
            )
            .show(ui, |ui| {
                let compact = ui.available_width() < 344.0;
                let anim_dur = if self.config.panel_animations { 0.16 } else { 0.0 };
                ui.horizontal(|ui| {
                    let tab_bg = if has_bg_img {
                        egui::Color32::from_rgba_unmultiplied(p.bg.r(), p.bg.g(), p.bg.b(), 196)
                    } else {
                        p.bg
                    };
                    egui::Frame::new()
                        .fill(tab_bg)
                        .stroke(egui::Stroke::new(1.0, p.line))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::same(2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = if compact { 1.0 } else { 2.0 };
                                let tab_font = if compact { 11.5 } else { 12.0 };
                                let pad_x = if compact { 7.0 } else { 10.0 };
                                let pill_layer = ui.painter().add(egui::Shape::Noop);
                                let mut tab_rects: [(Filter, egui::Rect); 5] =
                                    [(Filter::All, egui::Rect::NOTHING); 5];
                                let mut active_rect: Option<egui::Rect> = None;

                                for (i, filter) in LIST_FILTERS.into_iter().enumerate() {
                                    let picked = self.filter == filter;
                                    let galley = ui.painter().layout_no_wrap(
                                        filter.label().to_owned(),
                                        if picked {
                                            icons::bold_font(tab_font)
                                        } else {
                                            egui::FontId::proportional(tab_font)
                                        },
                                        p.text,
                                    );
                                    let w = (galley.size().x + pad_x * 2.0).max(36.0);
                                    let (rect, resp) = ui.allocate_exact_size(
                                        egui::vec2(w, 24.0),
                                        egui::Sense::click(),
                                    );
                                    tab_rects[i] = (filter, rect);
                                    if picked {
                                        active_rect = Some(rect);
                                    } else if resp.hovered() {
                                        ui.painter().rect_filled(rect, 6.0, p.hover);
                                    }
                                    let fg = if picked {
                                        p.accent
                                    } else if resp.hovered() {
                                        p.text
                                    } else {
                                        p.weak
                                    };
                                    ui.painter().text(
                                        rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        filter.label(),
                                        if picked {
                                            icons::bold_font(tab_font)
                                        } else {
                                            egui::FontId::proportional(tab_font)
                                        },
                                        fg,
                                    );
                                    if resp.clicked() {
                                        self.filter = filter;
                                        self.selected = 0;
                                        self.refresh();
                                    }
                                }
                                // 平滑滑动的激活胶囊指示器（仅在切换后 160ms 内重绘，静止零开销）
                                if let Some(target) = active_rect {
                                    let x0 = ctx.animate_value_with_time(
                                        egui::Id::NULL.with("clippin_tab_x0"),
                                        target.left(),
                                        anim_dur,
                                    );
                                    let w = ctx.animate_value_with_time(
                                        egui::Id::NULL.with("clippin_tab_w"),
                                        target.width(),
                                        anim_dur,
                                    );
                                    let pill = egui::Rect::from_min_size(
                                        egui::pos2(x0, target.top()),
                                        egui::vec2(w, target.height()),
                                    );
                                    ui.painter().set(
                                        pill_layer,
                                        egui::epaint::RectShape::new(
                                            pill,
                                            egui::CornerRadius::same(6),
                                            p.card,
                                            egui::Stroke::new(1.0, p.line),
                                            egui::StrokeKind::Inside,
                                        ),
                                    );
                                }
                            });
                        });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // 星标 = 表情包 / 收藏图库入口（Tab 也可循环切入）
                        let active = self.filter == Filter::Emoji;
                        let (rect, resp) = ui.allocate_exact_size(
                            egui::vec2(28.0, 28.0),
                            egui::Sense::click(),
                        );
                        let hot = resp.hovered();
                        if active {
                            ui.painter().rect_filled(rect.shrink(1.0), 7.0, p.sel);
                            ui.painter().rect_stroke(
                                rect.shrink(1.0),
                                7.0,
                                egui::Stroke::new(1.0, p.accent.gamma_multiply(0.5)),
                                egui::StrokeKind::Inside,
                            );
                        } else if hot {
                            ui.painter().rect_filled(rect.shrink(1.0), 7.0, p.hover);
                        }
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            if active {
                                icons::COLLECTION_PLAY.to_string()
                            } else {
                                icons::COLLECTION.to_string()
                            },
                            icons::font(17.0),
                            if active || hot { p.accent } else { p.weak },
                        );
                        if resp
                            .on_hover_text(tr(
                                "表情与收藏图库（Tab 可循环切换）",
                                "Emoji & Stickers (cycle with Tab)",
                            ))
                            .clicked()
                        {
                            self.filter = if active { Filter::All } else { Filter::Emoji };
                            if self.emoji_items.is_empty() {
                                self.emoji_items = clippin_core::emoji::list();
                            }
                            self.emoji_cursor = 0;
                            self.sync_emoji_pick();
                            self.emoji_msg = None;
                            self.selected = 0;
                            self.refresh();
                        }
                    });
                });

                let search_want = self.search_open && self.filter != Filter::Emoji;
                let search_t = ctx.animate_bool_with_time(
                    egui::Id::NULL.with("clippin_search_reveal"),
                    search_want,
                    if self.config.panel_animations { 0.14 } else { 0.0 },
                );
                if search_t > 0.05 {
                    ui.add_space(6.0 * search_t);
                    egui::Frame::new()
                        .fill(p.bg.gamma_multiply(search_t))
                        .stroke(egui::Stroke::new(
                            1.0,
                            p.accent.gamma_multiply(0.65 * search_t),
                        ))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(8, (4.0 * search_t).round() as i8))
                        .show(ui, |ui| {
                            ui.set_max_height((26.0 * search_t).max(2.0));
                            ui.horizontal(|ui| {
                                ui.label(icons::glyph(icons::SEARCH, 14.5).color(p.accent));
                                let clear_w = if self.query.is_empty() { 0.0 } else { 20.0 };
                                let w = (ui.available_width() - clear_w).max(60.0);
                                let response = ui.add(
                                    egui::TextEdit::singleline(&mut self.query)
                                        .frame(egui::Frame::NONE)
                                        .desired_width(w)
                                        .font(egui::FontId::proportional(13.0))
                                        .hint_text(tr(
                                            "搜索文字、路径或拼音首字母…",
                                            "Search text, paths or initials…",
                                        )),
                                );
                                if self.focus_search && search_want {
                                    response.request_focus();
                                    self.focus_search = false;
                                }
                                self.search_focused = response.has_focus();
                                if response.changed() {
                                    self.selected = 0;
                                    self.refresh();
                                }
                                if !self.query.is_empty() {
                                    let (cr, cresp) = ui.allocate_exact_size(
                                        egui::vec2(18.0, 18.0),
                                        egui::Sense::click(),
                                    );
                                    if cresp.hovered() {
                                        ui.painter().rect_filled(cr, 4.0, p.hover);
                                    }
                                    ui.painter().text(
                                        cr.center(),
                                        egui::Align2::CENTER_CENTER,
                                        icons::X_LG.to_string(),
                                        icons::font(12.0),
                                        if cresp.hovered() { p.accent } else { p.weak },
                                    );
                                    if cresp.on_hover_text(tr("清空搜索", "Clear search")).clicked() {
                                        self.query.clear();
                                        self.selected = 0;
                                        self.refresh();
                                    }
                                }
                            });
                        });
                }

                ui.add_space(6.0);
                let (line, _) = ui
                    .allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
                ui.painter().rect_filled(line, 0.0, p.line);
            });

        // ---------------------------------------------------------------- 底部快捷键提示（紧凑 32px）
        let footer_bg = if has_bg_img {
            egui::Color32::from_rgba_unmultiplied(p.bg.r(), p.bg.g(), p.bg.b(), 205)
        } else {
            p.bg
        };
        egui::Panel::bottom("status")
            .exact_size(32.0)
            .frame(
                egui::Frame::new()
                    .fill(footer_bg)
                    .inner_margin(egui::Margin {
                        left: 12,
                        right: 12,
                        top: 0,
                        bottom: 0,
                    }),
            )
            .show(ui, |ui| {
                let rect = ui.max_rect();
                let painter = ui.painter();
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        rect.left_top(),
                        egui::pos2(rect.right(), rect.top() + 1.0),
                    ),
                    0.0,
                    p.line,
                );
                let paste_key = self.config.key_paste.clone();
                let toast_active = self
                    .toast
                    .as_ref()
                    .is_some_and(|(_, until)| std::time::Instant::now() < *until);
                let compact_footer = rect.width() < 350.0;
                let hint_font = egui::FontId::proportional(11.0);
                let cy = rect.center().y + 0.5;
                if let Some(err) = &self.error {
                    painter.text(
                        egui::pos2(rect.left(), cy),
                        egui::Align2::LEFT_CENTER,
                        err,
                        hint_font,
                        p.danger,
                    );
                } else if let Some((text, until)) = &self.toast {
                    if toast_active {
                        let remain = until.saturating_duration_since(std::time::Instant::now()).as_secs_f32();
                        let alpha = if self.config.panel_animations {
                            (remain / 0.25).clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        let label = format!("✓ {text}");
                        let galley = painter.layout_no_wrap(
                            label.clone(),
                            hint_font.clone(),
                            p.accent.gamma_multiply(alpha),
                        );
                        let pill = egui::Rect::from_min_size(
                            egui::pos2(rect.left(), cy - 10.0),
                            egui::vec2(galley.size().x + 14.0, 20.0),
                        );
                        painter.rect_filled(pill, 6.0, p.sel.gamma_multiply(alpha));
                        painter.text(
                            pill.center(),
                            egui::Align2::CENTER_CENTER,
                            label,
                            hint_font,
                            p.accent.gamma_multiply(alpha),
                        );
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(60));
                    }
                } else {
                    let left_txt = if self.filter == Filter::Emoji {
                        tr(
                            "方向键 选 · Space 切组 · Tab 返回",
                            "Arrows · Space Switch · Tab Back",
                        )
                    } else if compact_footer {
                        tr("↑↓ · Tab · / 搜索", "↑↓ · Tab · / Find")
                    } else {
                        tr("↑↓ 选 · Tab 切类 · / 搜索", "↑↓ Select · Tab Filter · / Search")
                    };
                    painter.text(
                        egui::pos2(rect.left(), cy),
                        egui::Align2::LEFT_CENTER,
                        left_txt,
                        hint_font.clone(),
                        p.weak,
                    );
                    let right_txt = match self.config.preview_trigger.as_str() {
                        "off" => {
                            if is_en() {
                                format!("{paste_key} Paste · 1-9 Quick")
                            } else {
                                format!("{paste_key} 粘贴 · 1-9 快贴")
                            }
                        }
                        "space" => {
                            if is_en() {
                                format!("Space Preview · {paste_key} Paste")
                            } else {
                                format!("Space 预览 · {paste_key} 粘贴")
                            }
                        }
                        "hover" => {
                            if is_en() {
                                format!("Hover Preview · {paste_key} Paste")
                            } else {
                                format!("悬停预览 · {paste_key} 粘贴")
                            }
                        }
                        _ => {
                            if is_en() {
                                format!("Alt/Space Preview · {paste_key} Paste")
                            } else {
                                format!("Alt/Space 预览 · {paste_key} 粘贴")
                            }
                        }
                    };
                    painter.text(
                        egui::pos2(rect.right(), cy),
                        egui::Align2::RIGHT_CENTER,
                        right_txt,
                        hint_font,
                        p.weak,
                    );
                }
            });

        // ---------------------------------------------------------------- 多选操作条
        if !self.picked.is_empty() {
            let count = self.picked.len();
            egui::Panel::bottom("multi")
                .exact_size(30.0)
                .frame(
                    egui::Frame::new()
                        .fill(egui::Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::symmetric(12, 2)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(if is_en() {
                                format!("{count} selected")
                            } else {
                                format!("已选 {count} 条")
                            })
                            .small()
                            .color(p.accent),
                        );
                        if icons::text_button(
                            ui,
                            icons::TRASH,
                            tr("删除选中", "Delete"),
                            tr("把选中的这几条一起删掉", "Delete selected items"),
                        )
                        .clicked()
                        {
                            action =
                                Some(Action::DeleteMany(self.picked.iter().copied().collect()));
                        }
                        if icons::text_button(
                            ui,
                            icons::X_LG,
                            tr("取消选择", "Clear"),
                            tr("清空多选", "Clear selection"),
                        )
                        .clicked()
                        {
                            self.picked.clear();
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(tr(
                                    "Ctrl 点选 · Shift 连选",
                                    "Ctrl Toggle · Shift Range",
                                ))
                                .small()
                                .color(p.weak),
                            );
                        });
                    });
                });
        }

        // ---------------------------------------------------------------- 列表
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::TRANSPARENT)
                    .inner_margin(egui::Margin {
                        left: 10,
                        right: 10,
                        top: 8,
                        bottom: 0,
                    }),
            )
            .show(ui, |ui| {
                // 表情包 / 图库：和其它筛选一样直接在当前面板内展示，不再跳独立页
                if self.filter == Filter::Emoji {
                    self.emoji_inline(ui);
                    return;
                }
                if self.visible.is_empty() {
                    ui.add_space(44.0);
                    ui.vertical_centered(|ui| {
                        let (circle, _) =
                            ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::hover());
                        ui.painter().circle_filled(circle.center(), 24.0, p.bg);
                        ui.painter().circle_stroke(
                            circle.center(),
                            24.0,
                            egui::Stroke::new(1.0, p.line),
                        );
                        ui.painter().text(
                            circle.center(),
                            egui::Align2::CENTER_CENTER,
                            if self.query.is_empty() {
                                icons::CLIPBOARD.to_string()
                            } else {
                                icons::SEARCH.to_string()
                            },
                            icons::font(22.0),
                            p.weak,
                        );
                        ui.add_space(10.0);
                        let title = if self.query.is_empty() {
                            tr("还没有剪贴板记录", "No clipboard history yet")
                        } else {
                            tr("没有找到匹配的记录", "No matching items found")
                        };
                        ui.label(icons::bold_text(title, 13.5, p.text));
                        ui.add_space(3.0);
                        let sub = if self.query.is_empty() {
                            tr(
                                "复制文字、图片或截图后会自动出现在这里",
                                "Copied text, images, and screenshots will appear here",
                            )
                        } else {
                            tr(
                                "试试更短的关键词或切换上方分类筛选",
                                "Try a shorter keyword or switch the filter above",
                            )
                        };
                        ui.label(egui::RichText::new(sub).size(12.0).color(p.weak));
                        if self.query.is_empty() {
                            ui.add_space(12.0);
                            if icons::text_button(
                                ui,
                                icons::CROP,
                                tr("立即截图", "Capture Now"),
                                tr("启动区域截图", "Start region screenshot"),
                            )
                            .clicked()
                            {
                                let _ = clippin_core::ipc::call(
                                    &clippin_core::ipc::Request::StartCapture,
                                );
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        }
                    });
                    return;
                }

                let font = self.config.panel_font_size.clamp(11.0, 20.0);
                let card = self.view_mode == ViewMode::Card;
                let row_h = if card { CARD_H } else { Metrics::LIST_ROW_H };
                let mut hit: Option<(usize, RowOut)> = None;
                let total = self.visible.len();
                self.hovered_pos = None;

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, total, |ui, rows| {
                        for pos in rows {
                            let out = if card {
                                self.card_row(ui, pos, row_h, font, &p)
                            } else {
                                self.row(ui, pos, row_h, font, &p)
                            };
                            if out.hovered {
                                self.hovered_pos = Some(pos);
                            }
                            if out.clicked
                                || out.double
                                || out.menu.is_some()
                                || out.row_menu
                                || out.quick.is_some()
                            {
                                hit = Some((pos, out));
                            }
                        }
                    });

                if let Some((pos, out)) = hit {
                    if let Some(menu) = out.menu {
                        self.selected = pos;
                        match menu {
                            RowClick::Paste => action = Some(Action::Paste(pos)),
                            RowClick::Copy => action = Some(Action::Copy(pos)),
                            RowClick::CopyPath => action = Some(Action::CopyPath(pos)),
                            RowClick::Pin(id) => action = Some(Action::Pin(id)),
                            RowClick::Delete(id) => action = Some(Action::Delete(id)),
                            RowClick::Ocr(path) => action = Some(Action::Ocr(path)),
                            RowClick::SaveAs(path) => action = Some(Action::SaveAs(path)),
                            RowClick::PinWindow(path) => action = Some(Action::PinWindow(path)),
                            RowClick::ViewImage(path) => action = Some(Action::ViewImage(path)),
                            RowClick::CollectEmoji(path) => action = Some(Action::CollectEmoji(path)),
                            RowClick::Settings => open_settings = true,
                        }
                    } else if let Some(quick) = out.quick {
                        self.selected = pos;
                        match quick {
                            RowQuick::Copy => action = Some(Action::Copy(pos)),
                            RowQuick::Paste => action = Some(Action::Paste(pos)),
                            RowQuick::Pin(id) => action = Some(Action::Pin(id)),
                            RowQuick::Ocr(path) => action = Some(Action::Ocr(path)),
                            RowQuick::ViewImage(path) => action = Some(Action::ViewImage(path)),
                            RowQuick::More => {
                                let at = ctx
                                    .input(|i| i.pointer.latest_pos())
                                    .unwrap_or(egui::pos2(220.0, 220.0));
                                self.row_menu = Some((at, self.items[self.visible[pos]].id));
                                self.menu_guard = true;
                            }
                        }
                    } else if out.row_menu {
                        // 卡片上的「⋯」：在指针处弹行菜单
                        self.selected = pos;
                        let at = ctx
                            .input(|i| i.pointer.latest_pos())
                            .unwrap_or(egui::pos2(220.0, 220.0));
                        self.row_menu = Some((at, self.items[self.visible[pos]].id));
                        self.menu_guard = true;
                    } else if out.double {
                        self.selected = pos;
                        action = Some(Action::Paste(pos));
                    } else if out.clicked {
                        self.apply_click(pos, out.shift, out.ctrl);
                    }
                }
            });

        if let Some(action) = action {
            self.run_action(action, &ctx);
        }

        // ---------------------------------------------------------------- 顶栏菜单
        if let Some(at) = self.menu_at {
            let mut close = false;
            let area = egui::Area::new(egui::Id::NULL.with("top-menu"))
                .order(egui::Order::Foreground)
                .fixed_pos(at)
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style())
                        .fill(p.card)
                        .stroke(egui::Stroke::new(1.0, p.line))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(6, 6))
                        .show(ui, |ui| {
                            ui.set_width(MENU_W);
                            if menu_row(ui, icons::CROP, tr("开始截图", "Capture Screenshot")) {
                                let _ = clippin_core::ipc::call(&clippin_core::ipc::Request::StartCapture);
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                close = true;
                            }
                            if menu_row(
                                ui,
                                clippin_ui_kit::IconId::PinWindow.code(),
                                tr("贴图（当前剪贴板）", "Pin Clipboard"),
                            ) {
                                let _ =
                                    clippin_core::ipc::call(&clippin_core::ipc::Request::PinClipboard);
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                close = true;
                            }
                            if menu_row(ui, icons::UNDO, tr("恢复上次贴图", "Restore Last Pin")) {
                                let _ =
                                    clippin_core::ipc::call(&clippin_core::ipc::Request::RestoreLastPin);
                                close = true;
                            }
                            ui.separator();
                            if menu_row(ui, icons::GEAR, tr("设置…", "Settings…")) {
                                open_settings = true;
                                close = true;
                            }
                            if menu_row(ui, icons::TRASH, tr("清除记录…", "Clear History…")) {
                                self.clear_open = true;
                                self.clear_armed = None;
                                close = true;
                            }
                            if menu_row(ui, icons::TRASH, tr("清空未收藏", "Clear Unpinned")) {
                                let _ =
                                    clippin_core::ipc::call(&clippin_core::ipc::Request::ClearUnpinned);
                                self.set_toast(tr("已清空未收藏", "Unpinned items cleared"));
                                self.refresh();
                                close = true;
                            }
                            if menu_row(ui, icons::FOLDER_OPEN, tr("打开数据目录", "Open Data Folder")) {
                                let _ = clippin_core::shell::open_path(&clippin_core::paths::data_dir());
                                close = true;
                            }
                            if menu_row(ui, icons::RELOAD, tr("重新载入", "Reload")) {
                                self.refresh();
                                close = true;
                            }
                            ui.separator();
                            if menu_row(ui, icons::POWER, tr("退出 ClipPin", "Quit ClipPin")) {
                                let _ = clippin_core::ipc::call(&clippin_core::ipc::Request::Shutdown);
                                close = true;
                            }
                        });
                });

            // 菜单外随便点一下（或按 Esc）就收起
            let rect = area.response.rect;
            let guard = std::mem::take(&mut self.menu_guard);
            let pressed = ctx.input(|i| i.pointer.any_pressed());
            let pos = ctx.input(|i| i.pointer.latest_pos());
            let outside = pos.map(|q| !rect.contains(q)).unwrap_or(true);
            if close
                || (!guard && pressed && outside)
                || ctx.input(|i| i.key_pressed(egui::Key::Escape))
            {
                self.menu_at = None;
            }
        }

        // ---------------------------------------------------------------- 卡片行菜单
        if let Some((at, id)) = self.row_menu {
            let item = self.items.iter().find(|i| i.id == id).cloned();
            let mut close = false;
            let area = egui::Area::new(egui::Id::NULL.with("row-menu"))
                .order(egui::Order::Foreground)
                .fixed_pos(at)
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style())
                        .fill(p.card)
                        .stroke(egui::Stroke::new(1.0, p.line))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(6, 6))
                        .show(ui, |ui| {
                            ui.set_min_width(MENU_W);
                            if let Some(item) = &item {
                                if let Some(pick) = row_menu_items(
                                    ui,
                                    item.pinned,
                                    item.id,
                                    item.kind,
                                    item.blob_path.as_deref(),
                                ) {
                                    match pick {
                                        RowClick::Paste => {
                                            let pos = self.selected;
                                            self.run_action(Action::Paste(pos), &ctx);
                                        }
                                        RowClick::Copy => {
                                            let pos = self.selected;
                                            self.run_action(Action::Copy(pos), &ctx);
                                        }
                                        RowClick::CopyPath => {
                                            let pos = self.selected;
                                            self.run_action(Action::CopyPath(pos), &ctx);
                                        }
                                        RowClick::Pin(id) => {
                                            self.run_action(Action::Pin(id), &ctx);
                                        }
                                        RowClick::Delete(id) => {
                                            self.run_action(Action::Delete(id), &ctx);
                                        }
                                        RowClick::Ocr(path) => {
                                            self.run_action(Action::Ocr(path), &ctx);
                                        }
                                        RowClick::SaveAs(path) => {
                                            self.run_action(Action::SaveAs(path), &ctx);
                                        }
                                        RowClick::PinWindow(path) => {
                                            self.run_action(Action::PinWindow(path), &ctx);
                                        }
                                        RowClick::ViewImage(path) => {
                                            self.run_action(Action::ViewImage(path), &ctx);
                                        }
                                        RowClick::CollectEmoji(path) => {
                                            self.run_action(Action::CollectEmoji(path), &ctx);
                                        }
                                        RowClick::Settings => open_settings = true,
                                    }
                                    close = true;
                                }
                            }
                        });
                });
            let rect = area.response.rect;
            let guard = std::mem::take(&mut self.menu_guard);
            let pressed = ctx.input(|i| i.pointer.any_pressed());
            let pos = ctx.input(|i| i.pointer.latest_pos());
            let outside = pos.map(|q| !rect.contains(q)).unwrap_or(true);
            if close || (!guard && pressed && outside) {
                self.row_menu = None;
            }
        }

        // ---------------------------------------------------------------- 右下角拖拽改窗口大小
        {
            let p = theme::palette_for(&self.config);
            let r = ctx.content_rect();
            let gizmo = egui::vec2(24.0, 24.0);
            let origin = egui::pos2(r.right() - gizmo.x - 6.0, r.bottom() - gizmo.y - 6.0);
            let mut want: Option<egui::Vec2> = None;
            egui::Area::new(egui::Id::NULL.with("resize-grip"))
                .order(egui::Order::Foreground)
                .fixed_pos(origin)
                .show(&ctx, |ui| {
                    let (rect, resp) = ui.allocate_exact_size(gizmo, egui::Sense::drag());
                    if resp.drag_started() {
                        // 记按下那一刻的「尺寸 + 指针」，之后按指针位移推新尺寸：
                        // 窗口一变大指针相对窗口的位置就变了，用逐帧 delta 会自己跟自己打架。
                        self.grip_from = Some((r.width(), r.height()));
                        self.grip_press = resp.interact_pointer_pos();
                    }
                    if resp.dragged() {
                        if let (Some((w0, h0)), Some(p0)) = (self.grip_from, self.grip_press) {
                            if let Some(cur) = resp.interact_pointer_pos() {
                                let w = (w0 + (cur.x - p0.x))
                                    .clamp(PANEL_MIN_W, PANEL_MAX_W)
                                    .round();
                                let h = (h0 + (cur.y - p0.y))
                                    .clamp(PANEL_MIN_H, PANEL_MAX_H)
                                    .round();
                                if (w - r.width()).abs() > 0.5 || (h - r.height()).abs() > 0.5 {
                                    want = Some(egui::vec2(w, h));
                                }
                            }
                        }
                    }
                    if resp.drag_stopped() {
                        self.grip_from = None;
                        self.grip_press = None;
                    }
                    if resp.hovered() || resp.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
                    }
                    let tint = if resp.hovered() || resp.dragged() {
                        p.accent
                    } else {
                        p.line
                    };
                    // 三条斜线当抓手，空心三角形太抢眼
                    for i in 0..3 {
                        let off = 3.0 + i as f32 * 4.0;
                        let a = egui::pos2(rect.right() - 3.0 - off, rect.bottom() - 3.0);
                        let b = egui::pos2(rect.right() - 3.0, rect.bottom() - 3.0 - off);
                        ui.painter()
                            .line_segment([a, b], egui::Stroke::new(1.2, tint));
                    }
                });
            if let Some(size) = want {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            }
        }

        // ---------------------------------------------------------------- 悬浮放大预览（QuickLook）
        self.render_quicklook(&ctx);

        // ---------------------------------------------------------------- 清除对话框
        if self.clear_open {
            self.clear_dialog(&ctx);
        }

        if open_settings {
            // 设置页是独立进程的普通窗口。直接拉进程而不是走 IPC：
            // daemon 没起来时也能开设置，面板自己退场，别占着 560 的窄窗。
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::process::Command::new(exe).arg("--settings").spawn();
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        self.first_frame = false;
    }
}

/// 卡片第二行：给一眼能认出来的信息，不只「图片 420×340」。
fn card_detail(item: &ClipItem) -> String {
    match item.kind {
        ItemKind::Image => {
            let bytes = human_size(item.size);
            match ratio_of(&item.preview) {
                Some(ratio) => format!("PNG · {bytes} · {ratio}"),
                None => format!("PNG · {bytes}"),
            }
        }
        // 文件类的标题里已经有「N 个文件：路径」，再写一遍纯属占地方
        ItemKind::Files => String::new(),
        ItemKind::Html | ItemKind::Rtf => {
            let chars = item.text.as_deref().map(|t| t.chars().count()).unwrap_or(0);
            if chars == 0 {
                item.kind.label().to_owned()
            } else if is_en() {
                format!("{} · {chars} chars", item.kind.label())
            } else {
                format!("{} · {chars} 字符", item.kind.label())
            }
        }
        ItemKind::Text => {
            let chars = item.text.as_deref().map(|t| t.chars().count()).unwrap_or(0);
            let lines = item.text.as_deref().map(|t| t.lines().count()).unwrap_or(0);
            if chars == 0 {
                String::new()
            } else if lines > 1 {
                if is_en() {
                    format!("{chars} chars · {lines} lines")
                } else {
                    format!("{chars} 字符 · {lines} 行")
                }
            } else if is_en() {
                format!("{chars} chars")
            } else {
                format!("{chars} 字符")
            }
        }
    }
}

fn human_size(bytes: i64) -> String {
    let b = bytes.max(0) as f64;
    if b >= 1024.0 * 1024.0 {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    } else if b >= 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else {
        format!("{b:.0} B")
    }
}

/// 从「图片 420×340」里取宽高，只认常见画幅（16:9 / 4:3 / 21:9 …）。
/// 随便一个 21:17 也印上去，看着像时间，反而添乱。
fn ratio_of(preview: &str) -> Option<&'static str> {
    let idx = preview.find('×')?;
    let parse = |s: &str| -> Option<u32> {
        let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
        digits.parse().ok()
    };
    let w = parse(&preview[..idx])?;
    let h = parse(&preview[idx + '×'.len_utf8()..])?;
    if w == 0 || h == 0 {
        return None;
    }
    let g = gcd(w, h);
    let (a, b) = (w / g, h / g);
    Some(match (a, b) {
        (16, 9) => "16:9",
        (16, 10) => "16:10",
        (4, 3) => "4:3",
        (3, 2) => "3:2",
        (21, 9) => "21:9",
        (1, 1) => "1:1",
        (5, 4) => "5:4",
        (9, 16) => "9:16",
        _ => return None,
    })
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

/// 菜单里的一行：整行可点，图标 + 文字（左对齐，别居中）。
fn menu_row(ui: &mut egui::Ui, icon: char, text: &str) -> bool {
    let size = icons::current_size(ui);
    let p = theme::current(ui);
    let h = size + 13.0;
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 5.0, p.hover);
    }
    let color = if resp.hovered() { p.accent } else { p.weak };
    ui.painter().text(
        egui::pos2(rect.left() + 10.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        icon.to_string(),
        icons::font(size),
        color,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 32.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        egui::FontId::proportional(size),
        p.text,
    );
    resp.clicked()
}

/// 品牌标记：主色圆角方块 + 白色扫描框里的粗体 C（ClipPin 标识）。
fn brand_mark(ui: &egui::Ui, rect: egui::Rect, p: &theme::Palette) {
    let painter = ui.painter();
    painter.rect_filled(rect, 7.5, p.accent);
    painter.text(
        rect.center() + egui::vec2(0.0, -0.5),
        egui::Align2::CENTER_CENTER,
        "C",
        icons::bold_font(16.0),
        egui::Color32::WHITE,
    );
    let stroke = egui::Stroke::new(1.5, egui::Color32::WHITE);
    let b = rect.shrink(4.0);
    let arm = 3.8;
    let corners = [
        (b.left(), b.top(), 1.0_f32, 1.0_f32),
        (b.right(), b.top(), -1.0, 1.0),
        (b.left(), b.bottom(), 1.0, -1.0),
        (b.right(), b.bottom(), -1.0, -1.0),
    ];
    for (x, y, sx, sy) in corners {
        let tip = egui::pos2(x, y);
        painter.line_segment([egui::pos2(x + sx * arm, y), tip], stroke);
        painter.line_segment([tip, egui::pos2(x, y + sy * arm)], stroke);
    }
}

/// 行内右键点了哪一项。
#[derive(Clone)]
enum RowClick {
    Paste,
    Copy,
    CopyPath,
    Pin(i64),
    Delete(i64),
    /// 图片：识别文字。
    Ocr(String),
    /// 图片：另存为。
    SaveAs(String),
    /// 图片：贴到屏幕。
    PinWindow(String),
    /// 图片：打开独立大图预览界面。
    ViewImage(String),
    /// 图片：收藏到表情包。
    CollectEmoji(String),
    Settings,
}

impl PanelApp {
    #[allow(dead_code)]
    fn dark(&self) -> bool {
        match self.config.theme.to_ascii_lowercase().as_str() {
            "light" => false,
            "dark" => true,
            _ => !clippin_core::shell::system_uses_light_theme(),
        }
    }

    /// 画一行（56 DIP 行高、40 DIP 缩略图、标题/副标题两级）。
    ///
    /// 选中态为浅蓝底 + 左侧强调条（参考图没有外描边）；次动作随条目类型变化，
    /// 悬停或选中时才出现，图标 / 顺序来自共享动作表。
    fn row(
        &mut self,
        ui: &mut egui::Ui,
        pos: usize,
        row_h: f32,
        font: f32,
        p: &theme::Palette,
    ) -> RowOut {
        let item = self.items[self.visible[pos]].clone();
        let selected = pos == self.selected;
        let picked = self.picked.contains(&item.id);
        let pinned = item.pinned;
        let id = item.id;
        let kind = item.kind;
        let actions_for = row_actions_for(kind);

        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), row_h),
            egui::Sense::click(),
        );
        let r = rect.shrink2(egui::vec2(0.0, 2.0));
        let painter = ui.painter().clone();
        let actions = row_action_rects(rect, actions_for.len());

        // 底色：选中/多选浅蓝 + 细强调描边 + 左侧精致圆角竖条（带可开关的平滑微动效）；悬停平滑淡入
        let sel_dur = if self.config.panel_animations { 0.13 } else { 0.0 };
        let hov_dur = if self.config.panel_animations { 0.10 } else { 0.0 };
        let sel_t = ui.ctx().animate_bool_with_time(
            egui::Id::NULL.with(("clippin_row_sel", id)),
            picked || selected,
            sel_dur,
        );
        let hov_t = ui.ctx().animate_bool_with_time(
            egui::Id::NULL.with(("clippin_row_hov", id)),
            response.hovered() && !(picked || selected),
            hov_dur,
        );
        if sel_t > 0.02 {
            let fill = egui::Color32::from_rgba_unmultiplied(
                p.sel.r(),
                p.sel.g(),
                p.sel.b(),
                (p.sel.a() as f32 * sel_t).round() as u8,
            );
            painter.rect_filled(r, 9.0, fill);
            painter.rect_stroke(
                r,
                9.0,
                egui::Stroke::new(1.0, p.accent.gamma_multiply(0.28 * sel_t)),
                egui::StrokeKind::Inside,
            );
            let bar = egui::Rect::from_center_size(
                egui::pos2(r.left() + 3.0, r.center().y),
                egui::vec2(3.0, 22.0 * sel_t),
            );
            painter.rect_filled(bar, 1.5, p.accent.gamma_multiply(sel_t));
        } else if hov_t > 0.02 {
            let hfill = egui::Color32::from_rgba_unmultiplied(
                p.hover.r(),
                p.hover.g(),
                p.hover.b(),
                (p.hover.a() as f32 * hov_t).round() as u8,
            );
            painter.rect_filled(r, 9.0, hfill);
        }

        // 左侧 40 DIP 统一质感缩略图 / 柔色分类徽章
        let thumb_side = Metrics::THUMB.min(row_h - 10.0);
        let thumb = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 10.0, rect.center().y - thumb_side / 2.0),
            egui::vec2(thumb_side, thumb_side),
        );
        let mut drew_thumb = false;
        if matches!(item.kind, ItemKind::Image) {
            // 统一 40×40 圆角相框承载图片缩略图，无论横图竖图都整齐利落
            painter.rect_filled(thumb, 8.0, p.bg);
            if let Some(texture) = self.texture_for(ui.ctx(), &item) {
                let inner = thumb.shrink(2.0);
                let native = texture.resolution_vec2();
                let scale = (inner.width() / native.x.max(1.0))
                    .min(inner.height() / native.y.max(1.0))
                    .max(0.01);
                let dst = egui::Rect::from_center_size(inner.center(), native * scale);
                egui::Image::new(egui::load::SizedTexture::new(texture.id(), dst.size()))
                    .corner_radius(egui::CornerRadius::same(6))
                    .paint_at(ui, dst);
                drew_thumb = true;
            }
            painter.rect_stroke(
                thumb,
                8.0,
                egui::Stroke::new(1.0, p.line),
                egui::StrokeKind::Inside,
            );
        }
        if !drew_thumb {
            let (badge_bg, badge_fg, icon) = match item.kind {
                ItemKind::Text => (
                    if p.dark {
                        egui::Color32::from_rgba_unmultiplied(76, 141, 246, 30)
                    } else {
                        egui::Color32::from_rgba_unmultiplied(21, 91, 215, 16)
                    },
                    p.accent,
                    icons::FILE_TEXT,
                ),
                ItemKind::Files => (
                    if p.dark {
                        egui::Color32::from_rgba_unmultiplied(245, 158, 11, 32)
                    } else {
                        egui::Color32::from_rgba_unmultiplied(217, 119, 6, 20)
                    },
                    egui::Color32::from_rgb(217, 119, 6),
                    icons::FOLDER,
                ),
                ItemKind::Image => (p.bg, p.weak, icons::IMAGE),
                _ => (
                    if p.dark {
                        egui::Color32::from_rgba_unmultiplied(129, 140, 248, 32)
                    } else {
                        egui::Color32::from_rgba_unmultiplied(99, 102, 241, 18)
                    },
                    egui::Color32::from_rgb(99, 102, 241),
                    icons::CLIPBOARD,
                ),
            };
            painter.rect_filled(thumb, 8.0, badge_bg);
            painter.rect_stroke(
                thumb,
                8.0,
                egui::Stroke::new(1.0, badge_fg.gamma_multiply(0.18)),
                egui::StrokeKind::Inside,
            );
            painter.text(
                thumb.center(),
                egui::Align2::CENTER_CENTER,
                icon.to_string(),
                icons::font(18.0),
                badge_fg,
            );
        }

        // 右侧次动作：仅在悬停或选中行展开；静止行只保留精巧置顶标或 1-9 快贴角标，界面更清爽
        let show_actions = selected || picked || response.hovered();
        let right_limit = if show_actions && !actions.is_empty() {
            actions[0].left() - Metrics::SPACE_2
        } else {
            rect.right() - 28.0
        };
        let text_x = thumb.right() + Metrics::SPACE_3;
        let fields = self.config.image_info_list();
        let daily_num = self.daily_shot_numbers.get(&item.id).copied();
        let (title, meta) = row_texts_with_fields(&item, &fields, daily_num);
        let title_clip = egui::Rect::from_min_max(
            egui::pos2(text_x, rect.top() + 5.0),
            egui::pos2(right_limit.max(text_x), rect.center().y + 2.0),
        );
        painter.with_clip_rect(title_clip).text(
            egui::pos2(text_x, rect.center().y - 9.0),
            egui::Align2::LEFT_CENTER,
            &title,
            if selected {
                icons::bold_font(font - 0.5)
            } else {
                egui::FontId::proportional(font - 0.5)
            },
            p.text,
        );
        let meta_clip = egui::Rect::from_min_max(
            egui::pos2(text_x, rect.center().y + 3.0),
            egui::pos2(right_limit.max(text_x), rect.bottom() - 4.0),
        );
        painter.with_clip_rect(meta_clip).text(
            egui::pos2(text_x, rect.center().y + 10.5),
            egui::Align2::LEFT_CENTER,
            &meta,
            egui::FontId::proportional((font - 2.5).max(11.0)),
            p.weak,
        );

        let mut quick = None;
        let mut any_action_hovered = false;
        if show_actions {
            let base_color = if selected || picked { p.accent } else { p.weak };
            for (i, (aid, act)) in actions_for.iter().enumerate() {
                let ar = actions[i];
                let act = *act;
                let icon_id = match act {
                    RowAction::Pin if pinned => clippin_ui_kit::IconId::PinFilled,
                    RowAction::Pin => clippin_ui_kit::IconId::Pin,
                    RowAction::ViewImage => clippin_ui_kit::IconId::Image,
                    _ => action(*aid).icon,
                };
                let tip = match act {
                    RowAction::Pin if pinned => tr("取消置顶（Ctrl+P）", "Unpin (Ctrl+P)"),
                    RowAction::Pin => tr("置顶条目（Ctrl+P）", "Pin (Ctrl+P)"),
                    RowAction::ViewImage => tr("查看大图（打开独立预览界面）", "View Image"),
                    RowAction::More => tr("更多操作", "More"),
                    RowAction::Ocr => tr("识别文字（Ctrl+O）", "OCR Text (Ctrl+O)"),
                    RowAction::Copy => tr("复制（Ctrl+C）", "Copy (Ctrl+C)"),
                    RowAction::Paste => tr("粘贴（Enter）", "Paste (Enter)"),
                };
                let resp = ui
                    .interact(
                        ar,
                        ui.scope_id().with(("row-quick", pos, i)),
                        egui::Sense::click(),
                    )
                    .on_hover_text(tip);
                let hot = resp.hovered();
                if hot {
                    any_action_hovered = true;
                    ui.painter().rect_filled(ar.shrink(3.0), 7.0, p.hover);
                }
                let color = if hot || (pinned && matches!(act, RowAction::Pin)) {
                    p.accent
                } else {
                    base_color
                };
                ui.painter().text(
                    ar.center(),
                    egui::Align2::CENTER_CENTER,
                    icon_id.code().to_string(),
                    icons::font(17.5),
                    color,
                );
                if resp.clicked() {
                    quick = Some(match act {
                        RowAction::Ocr => {
                            RowQuick::Ocr(item.blob_path.clone().unwrap_or_default())
                        }
                        RowAction::ViewImage => {
                            RowQuick::ViewImage(item.blob_path.clone().unwrap_or_default())
                        }
                        RowAction::Copy => RowQuick::Copy,
                        RowAction::Paste => RowQuick::Paste,
                        RowAction::Pin => RowQuick::Pin(id),
                        RowAction::More => RowQuick::More,
                    });
                }
            }
        } else if pinned {
            painter.text(
                egui::pos2(rect.right() - 16.0, rect.center().y),
                egui::Align2::CENTER_CENTER,
                clippin_ui_kit::IconId::PinFilled.code().to_string(),
                icons::font(14.5),
                p.accent,
            );
        } else if pos < 9 {
            let badge = egui::Rect::from_center_size(
                egui::pos2(rect.right() - 16.0, rect.center().y),
                egui::vec2(18.0, 18.0),
            );
            painter.rect_filled(badge, 5.0, p.bg);
            painter.text(
                badge.center(),
                egui::Align2::CENTER_CENTER,
                format!("{}", pos + 1),
                egui::FontId::proportional(10.5),
                p.weak,
            );
        }

        let mut menu = None;
        let blob = item.blob_path.clone();
        response.context_menu(|ui| {
            menu = row_menu_items(ui, pinned, id, item.kind, blob.as_deref());
        });

        // 文字/文件条目：鼠标悬停自动弹出气泡显示大部分内容（无需按任何快捷键，类似按钮提示）
        if !matches!(item.kind, ItemKind::Image)
            && !any_action_hovered
            && self.row_menu.is_none()
            && self.menu_at.is_none()
        {
            let full = item.text.as_deref().unwrap_or(item.preview.as_str());
            if !full.trim().is_empty() {
                let total_chars = full.chars().count();
                let snippet: String = full.chars().take(1000).collect();
                let tip_body = if total_chars > 1000 {
                    if is_en() {
                        format!("{snippet}…\n({total_chars} chars total)")
                    } else {
                        format!("{snippet}…\n（共 {total_chars} 字符）")
                    }
                } else {
                    snippet
                };
                response.clone().on_hover_ui(|ui| {
                    ui.set_max_width(360.0);
                    ui.add(
                        egui::Label::new(egui::RichText::new(&tip_body).size(12.5).color(p.text))
                            .wrap(),
                    );
                });
            }
        }

        if (response.clicked() || self.scroll_to_selected) && pos == self.selected {
            response.scroll_to_me(Some(egui::Align::Center));
            if self.scroll_to_selected {
                self.scroll_to_selected = false;
            }
        }
        let mods = ui.input(|i| i.modifiers);
        RowOut {
            clicked: response.clicked(),
            double: response.double_clicked(),
            hovered: response.hovered(),
            ctrl: mods.ctrl,
            shift: mods.shift,
            menu,
            row_menu: false,
            quick,
        }
    }

    /// 卡片：图片走缩略图，文本/文件只在左边挂一个小图标。
    /// 三行信息——标题、类型细节、来源+时间，别只剩一个「图片 420×340」。
    fn card_row(
        &mut self,
        ui: &mut egui::Ui,
        pos: usize,
        row_h: f32,
        font: f32,
        p: &theme::Palette,
    ) -> RowOut {
        let item = self.items[self.visible[pos]].clone();
        let selected = pos == self.selected;
        let picked = self.picked.contains(&item.id);
        let is_image = matches!(item.kind, ItemKind::Image);
        let thumb = if is_image {
            self.texture_for(ui.ctx(), &item)
        } else {
            None
        };

        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), row_h),
            egui::Sense::click(),
        );
        // 两侧各让出一点，卡片比列表行窄一圈（只留 2px，密一点能多放一条）
        let card = rect.shrink2(egui::vec2(2.0, 1.5));
        let card = if card.height() > 8.0 { card } else { rect };
        let painter = ui.painter();

        // 一条一张卡：先铺一层向下的淡投影当"边框"，比一圈描边更接近 Win 原生
        painter.rect_filled(
            card.translate(egui::vec2(0.0, 2.0)),
            10.5,
            egui::Color32::from_black_alpha(16),
        );
        if picked || selected {
            // 选中不套粗边，整张卡压深一档，再用 1px 深灰收口
            painter.rect_filled(card, 9.5, egui::Color32::from_rgb(170, 174, 182));
            painter.rect_filled(
                card.shrink(1.0),
                9.0,
                egui::Color32::from_rgb(226, 228, 233),
            );
        } else if response.hovered() {
            painter.rect_filled(card, 9.5, p.hover);
        } else {
            painter.rect_filled(card, 9.5, p.card);
        }

        // ---- 左侧：图片给缩略图，其余只给一个小图标
        let text_left = if is_image {
            let thumb_rect = egui::Rect::from_min_size(
                egui::pos2(card.left() + 5.0, card.top() + 5.0),
                egui::vec2(76.0, card.height() - 10.0),
            );
            match &thumb {
                Some(texture) => {
                    painter.rect_filled(thumb_rect, 7.0, p.hover);
                    let native = texture.resolution_vec2();
                    let scale = (thumb_rect.width() / native.x)
                        .min(thumb_rect.height() / native.y)
                        .max(0.01);
                    let size = native * scale;
                    let dst = egui::Rect::from_center_size(thumb_rect.center(), size);
                    painter.with_clip_rect(thumb_rect).image(
                        texture.id(),
                        dst,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
                None => {
                    painter.rect_filled(thumb_rect, 7.0, p.hover);
                    painter.text(
                        thumb_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        icons::IMAGE.to_string(),
                        icons::font(26.0),
                        p.weak,
                    );
                }
            }
            thumb_rect.right() + 8.0
        } else {
            let icon = if item.pinned {
                icons::STARS
            } else {
                match item.kind {
                    ItemKind::Files => icons::FOLDER,
                    ItemKind::Html | ItemKind::Rtf => icons::TYPE,
                    _ => icons::FILE_TEXT,
                }
            };
            let color = if item.pinned || selected {
                p.accent
            } else {
                p.weak
            };
            // 小图标，只占左边一小块，不和图片抢同样大的位置
            painter.text(
                egui::pos2(card.left() + 13.0, card.top() + 6.0 + font * 0.5),
                egui::Align2::CENTER_CENTER,
                icon.to_string(),
                icons::font(font + 2.0),
                color,
            );
            card.left() + 26.0
        };

        // ---- 三行文字
        let text_right = card.right() - 32.0;
        // 图片的「图片 」两个字是废话，缩略图已经说明了
        let title = if is_image {
            item.preview.trim_start_matches("图片 ").to_owned()
        } else {
            item.preview.replace(['\n', '\r'], " ")
        };
        painter
            .with_clip_rect(egui::Rect::from_min_max(
                egui::pos2(text_left, card.top() + 2.0),
                egui::pos2(text_right, card.top() + 2.0 + font * 1.35),
            ))
            .text(
                egui::pos2(text_left, card.top() + 3.5),
                egui::Align2::LEFT_TOP,
                &title,
                egui::FontId::proportional(font),
                p.text,
            );

        let detail = card_detail(&item);
        if !detail.is_empty() {
            let top = card.top() + 6.0 + font * 1.38;
            painter
                .with_clip_rect(egui::Rect::from_min_max(
                    egui::pos2(text_left, top),
                    egui::pos2(text_right, top + font),
                ))
                .text(
                    egui::pos2(text_left, top),
                    egui::Align2::LEFT_TOP,
                    &detail,
                    egui::FontId::proportional(font - 3.0),
                    p.weak,
                );
        }

        let source = item.source_app.as_deref().unwrap_or("");
        let meta = if source.is_empty() {
            ago(item.created_at)
        } else {
            format!("{source}  ·  {}", ago(item.created_at))
        };
        painter
            .with_clip_rect(egui::Rect::from_min_max(
                egui::pos2(text_left, card.bottom() - 15.0),
                egui::pos2(text_right, card.bottom()),
            ))
            .text(
                egui::pos2(text_left, card.bottom() - 7.0),
                egui::Align2::LEFT_CENTER,
                &meta,
                egui::FontId::proportional(font - 3.0),
                p.weak,
            );

        // ---- 右上「⋯」/ 右下置顶（命中区 20，别把正文挤太窄）
        let dots = egui::Rect::from_center_size(
            egui::pos2(card.right() - 14.0, card.top() + 12.0),
            egui::vec2(20.0, 20.0),
        );
        if response.hovered() {
            painter.rect_filled(dots, 6.0, p.hover);
        }
        painter.text(
            dots.center(),
            egui::Align2::CENTER_CENTER,
            icons::THREE_DOTS.to_string(),
            icons::font(font - 1.0),
            p.weak,
        );

        let pin = egui::Rect::from_center_size(
            egui::pos2(card.right() - 14.0, card.bottom() - 12.0),
            egui::vec2(20.0, 20.0),
        );
        if response.hovered() {
            painter.rect_filled(pin, 6.0, p.hover);
        }
        painter.text(
            pin.center(),
            egui::Align2::CENTER_CENTER,
            icons::PIN.to_string(),
            icons::font(font - 2.0),
            if item.pinned { p.accent } else { p.weak },
        );

        // 点击要分清落在「⋯ / 图钉 / 正文」
        let at = ui.ctx().pointer_interact_pos();
        let mut menu = None;
        let mut row_menu = false;
        let mut pin_clicked = false;
        if response.clicked() {
            if let Some(q) = at {
                if dots.contains(q) {
                    row_menu = true;
                } else if pin.contains(q) {
                    pin_clicked = true;
                }
            }
        }
        if pin_clicked {
            menu = Some(RowClick::Pin(item.id));
        }

        let id = item.id;
        let pinned = item.pinned;
        let blob = item.blob_path.clone();
        response.context_menu(|ui| {
            menu = row_menu_items(ui, pinned, id, item.kind, blob.as_deref());
        });

        let mods = ui.input(|i| i.modifiers);
        RowOut {
            clicked: response.clicked() && !row_menu && !pin_clicked,
            double: response.double_clicked(),
            hovered: response.hovered(),
            ctrl: mods.ctrl,
            shift: mods.shift,
            menu,
            row_menu,
            quick: None,
        }
    }

    /// 单击：普通点 = 单选并清空多选；Ctrl = 加/减选；Shift = 连选一段。
    fn apply_click(&mut self, pos: usize, shift: bool, ctrl: bool) {
        if shift {
            let start = self.anchor.unwrap_or(pos);
            let (a, b) = if start <= pos {
                (start, pos)
            } else {
                (pos, start)
            };
            self.picked.clear();
            for i in a..=b {
                if let Some(&idx) = self.visible.get(i) {
                    self.picked.insert(self.items[idx].id);
                }
            }
            self.selected = pos;
            return;
        }
        if ctrl {
            if let Some(&idx) = self.visible.get(pos) {
                let id = self.items[idx].id;
                if !self.picked.remove(&id) {
                    self.picked.insert(id);
                }
            }
            self.selected = pos;
            self.anchor = Some(pos);
            return;
        }
        self.selected = pos;
        self.picked.clear();
        self.anchor = Some(pos);
    }

    /// 记录窗口尺寸：变化后停手 500ms 才写盘，拖拽过程中不反复落配置。
    fn track_size(&mut self, ctx: &egui::Context) {
        let Some(size) = ctx.input(|i| i.viewport().inner_rect.map(|r| r.size())) else {
            return;
        };
        let (w, h) = (size.x.round(), size.y.round());
        if w < 10.0 || h < 10.0 {
            return;
        }
        if (w - self.last_size.0).abs() < 1.0 && (h - self.last_size.1).abs() < 1.0 {
            return;
        }
        self.last_size = (w, h);
        self.size_dirty_at =
            Some(std::time::Instant::now() + std::time::Duration::from_millis(500));
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }

    /// 悬浮放大预览窗口（QuickLook）：支持 Alt+悬停 / Space 开关 / 自动悬停，
    /// 附着在剪贴板面板左或右侧且不抢焦点，图片高清放大、文本完整展示。
    fn render_quicklook(&mut self, ctx: &egui::Context) {
        if self.filter == Filter::Emoji
            || self.clear_open
            || self.menu_at.is_some()
            || self.row_menu.is_some()
        {
            return;
        }
        let trigger = self.config.preview_trigger.to_ascii_lowercase();
        if trigger == "off" {
            return;
        }
        let alt_held = ctx.input(|i| i.modifiers.alt) || win_alt_down();
        let target_pos = match trigger.as_str() {
            "hover" => self.hovered_pos.or_else(|| self.quicklook_pinned.then_some(self.selected)),
            "space" => self.quicklook_pinned.then_some(self.selected),
            _ => {
                // 默认 "alt"：按住 Alt（悬停条目或当前选中条目），或 Space 开关固定
                if alt_held {
                    self.hovered_pos.or(Some(self.selected))
                } else if self.quicklook_pinned {
                    Some(self.selected)
                } else {
                    None
                }
            }
        };
        let Some(pos) = target_pos else {
            return;
        };
        let Some(&item_idx) = self.visible.get(pos) else {
            return;
        };
        let item = self.items[item_idx].clone();
        let is_image = item.kind == ItemKind::Image;
        let tex = if is_image {
            self.preview_texture_for(ctx, &item)
        } else {
            None
        };
        let p = theme::palette_for(&self.config);

        // 计算预览窗口理想尺寸（图片按原比例缩放至最大 520×420；文本固定 440×340）
        let header_h = 36.0;
        let (pw, ph) = if let Some(t) = &tex {
            let nat = t.resolution_vec2();
            let max_w = 520.0_f32;
            let max_h = 400.0_f32;
            let s = (max_w / nat.x.max(1.0)).min(max_h / nat.y.max(1.0)).min(1.0);
            let iw = (nat.x * s).clamp(240.0, max_w);
            let ih = (nat.y * s).clamp(140.0, max_h);
            (iw + 20.0, ih + header_h + 22.0)
        } else {
            (440.0, 340.0)
        };

        let outer = ctx
            .input(|i| i.viewport().outer_rect)
            .unwrap_or_else(|| egui::Rect::from_min_size(egui::pos2(200.0, 120.0), egui::vec2(380.0, 520.0)));
        let (qx, qy) = place_quicklook_beside(outer, (pw, ph));
        let fields = self.config.image_info_list();
        let daily_num = self.daily_shot_numbers.get(&item.id).copied();
        let (title, meta) = row_texts_with_fields(&item, &fields, daily_num);
        let full_text = item
            .text
            .clone()
            .unwrap_or_else(|| item.preview.clone());

        let builder = egui::ViewportBuilder::default()
            .with_title(tr("ClipPin 预览", "ClipPin Preview"))
            .with_decorations(false)
            .with_always_on_top()
            .with_active(false)
            .with_resizable(false)
            .with_taskbar(false)
            .with_mouse_passthrough(true)
            .with_position(egui::pos2(qx, qy))
            .with_inner_size(egui::vec2(pw, ph));

        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("clippin-quicklook-preview"),
            builder,
            |qctx, _class| {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(p.card)
                            .stroke(egui::Stroke::new(1.5, p.accent.gamma_multiply(0.55)))
                            .corner_radius(10)
                            .inner_margin(egui::Margin::same(10)),
                    )
                    .show(qctx, |ui| {
                        // 顶部信息栏
                        ui.horizontal(|ui| {
                            ui.label(icons::bold_text(&title, 13.0, p.text));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(egui::RichText::new(&meta).size(11.0).color(p.weak));
                            });
                        });
                        ui.add_space(4.0);
                        let (sep, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 1.0),
                            egui::Sense::hover(),
                        );
                        ui.painter().rect_filled(sep, 0.0, p.line);
                        ui.add_space(6.0);

                        if let Some(t) = &tex {
                            let avail = ui.available_size();
                            let nat = t.resolution_vec2();
                            let s = (avail.x / nat.x.max(1.0))
                                .min(avail.y / nat.y.max(1.0))
                                .min(1.0);
                            let dst = nat * s;
                            ui.centered_and_justified(|ui| {
                                egui::Frame::new()
                                    .fill(p.bg)
                                    .stroke(egui::Stroke::new(1.0, p.line))
                                    .corner_radius(6)
                                    .inner_margin(egui::Margin::same(2))
                                    .show(ui, |ui| {
                                        ui.add(egui::Image::new(t).fit_to_exact_size(dst));
                                    });
                            });
                        } else {
                            let shown: String = full_text.chars().take(4000).collect();
                            let truncated = full_text.chars().count() > 4000;
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(if truncated {
                                                if is_en() {
                                                    format!("{shown}\n\n…({} chars total)", full_text.chars().count())
                                                } else {
                                                    format!("{shown}\n\n…（共 {} 字符）", full_text.chars().count())
                                                }
                                            } else {
                                                shown
                                            })
                                            .size(13.0)
                                            .color(p.text),
                                        )
                                        .wrap(),
                                    );
                                });
                        }
                    });
            },
        );
        // 按住 Alt 期间定时刷一帧，松开 Alt 后立刻收起预览
        if alt_held {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }
    }

    /// 清除对话框：照 Edge「清除浏览数据」的路子——先选时间段，再点两次确认。
    fn clear_dialog(&mut self, ctx: &egui::Context) {
        let p = theme::palette_for(&self.config);
        let screen = ctx.content_rect();
        const W: f32 = 400.0;

        // 遮罩：把底下的列表挡住，避免误点
        let mut dismiss = false;
        egui::Area::new(egui::Id::NULL.with("clear-mask"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) =
                    ui.allocate_exact_size(screen.size(), egui::Sense::click_and_drag());
                ui.painter()
                    .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(66));
                if resp.clicked() {
                    dismiss = true;
                }
            });
        if dismiss {
            self.clear_open = false;
            self.clear_armed = None;
            return;
        }

        let cutoff = self.clear_range.cutoff();
        let include_pinned = !self.clear_keep_pinned;
        let count = self
            .store
            .as_ref()
            .map(|s| s.count_before(cutoff, include_pinned))
            .unwrap_or(0);

        let mut range = self.clear_range;
        let mut keep = self.clear_keep_pinned;
        let mut armed = self.clear_armed;
        let mut cancel = false;
        let mut do_clear = false;

        let at = egui::pos2(screen.center().x - W / 2.0, screen.center().y - 180.0);
        egui::Area::new(egui::Id::NULL.with("clear-dialog"))
            .order(egui::Order::Foreground)
            .fixed_pos(at)
            .show(ctx, |ui| {
                theme::card(&p, 12)
                    .inner_margin(egui::Margin::symmetric(18, 16))
                    .show(ui, |ui| {
                        ui.set_width(W - 6.0);
                        ui.vertical(|ui| {
                            ui.label(icons::colored_job(
                                icons::TRASH,
                                tr("清除剪贴板记录", "Clear Clipboard History"),
                                16.0,
                                p.text,
                            ));
                            ui.add_space(3.0);
                            ui.label(
                                egui::RichText::new(tr(
                                    "选一个时间段，这个范围内的记录会被删掉。",
                                    "Choose a time range to delete matching history items.",
                                ))
                                .small()
                                .color(p.weak),
                            );
                            ui.add_space(10.0);
                            for r in ClearRange::ALL {
                                ui.selectable_value(&mut range, r, r.label());
                            }
                            ui.add_space(8.0);
                            ui.checkbox(&mut keep, tr("保留置顶项", "Keep pinned items"));
                            ui.add_space(6.0);
                            let danger = egui::Color32::from_rgb(176, 44, 44);
                            ui.label(
                                egui::RichText::new(if is_en() {
                                    format!("{count} items will be deleted")
                                } else {
                                    format!("将删除 {count} 条记录")
                                })
                                .small()
                                .color(if count > 0 { p.text } else { p.weak }),
                            );
                            if keep != self.clear_keep_pinned {
                                // 勾选变了，计数需要按新口径重算，下一帧再画
                                ui.ctx().request_repaint();
                            }
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                if icons::text_button(
                                    ui,
                                    icons::X_LG,
                                    tr("取消", "Cancel"),
                                    tr("什么都不做", "Cancel"),
                                )
                                .clicked()
                                {
                                    cancel = true;
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let armed_now =
                                            armed.is_some_and(|t| std::time::Instant::now() < t);
                                        let label = if armed_now {
                                            tr("再点一次，确认清除", "Click again to confirm")
                                        } else {
                                            tr("清除", "Clear")
                                        };
                                        let button = egui::Button::new(icons::colored_job(
                                            if armed_now { icons::WARN } else { icons::TRASH },
                                            label,
                                            14.0,
                                            egui::Color32::WHITE,
                                        ))
                                        .fill(if armed_now {
                                            danger
                                        } else {
                                            egui::Color32::from_rgb(140, 52, 52)
                                        });
                                        if ui.add(button).clicked() {
                                            if armed_now {
                                                do_clear = true;
                                            } else {
                                                armed = Some(
                                                    std::time::Instant::now()
                                                        + std::time::Duration::from_secs(3),
                                                );
                                            }
                                        }
                                    },
                                );
                            });
                            if armed.is_some() {
                                ui.ctx()
                                    .request_repaint_after(std::time::Duration::from_millis(400));
                                if armed.is_some_and(|t| std::time::Instant::now() >= t) {
                                    armed = None;
                                }
                            }
                        });
                    });
            });

        self.clear_range = range;
        self.clear_keep_pinned = keep;
        self.clear_armed = armed;
        if cancel {
            self.clear_open = false;
            self.clear_armed = None;
        }
        if do_clear {
            // 所有变更走 daemon 的唯一写入口；只有真实成功才刷新并提示成功。
            let request = if keep {
                clippin_core::ipc::Request::ClearBefore { ts: cutoff }
            } else {
                clippin_core::ipc::Request::ClearIncludingPinned { ts: cutoff }
            };
            let outcome = match clippin_core::ipc::call(&request) {
                Ok(clippin_core::ipc::Response::Ok) => Ok(()),
                Ok(clippin_core::ipc::Response::Err(err)) => Err(err),
                Ok(other) => Err(format!("未预期响应: {other:?}")),
                Err(err) => Err(err.to_string()),
            };
            match outcome {
                Ok(()) => {
                    self.picked.clear();
                    self.refresh();
                    self.set_toast(tr("已清除所选时间段记录", "Cleared selected history"));
                }
                Err(err) => self.error = Some(format!("{}: {err}", tr("清除失败", "Clear failed"))),
            }
            self.clear_open = false;
            self.clear_armed = None;
        }
    }
}

/// 发送带结果的变更请求：只有 daemon 返回 Ok 才算成功。
fn ipc_mut(request: clippin_core::ipc::Request) -> Result<(), String> {
    match clippin_core::ipc::call(&request) {
        Ok(clippin_core::ipc::Response::Ok) => Ok(()),
        Ok(clippin_core::ipc::Response::Err(err)) => Err(err),
        Ok(other) => Err(format!("未预期响应: {other:?}")),
        Err(err) => Err(err.to_string()),
    }
}

/// 从 daemon 取当前生效配置快照（初始化面板、设置页回写都以它为准）。
fn fetch_config_snapshot() -> Option<(Config, u64)> {
    match clippin_core::ipc::call(&clippin_core::ipc::Request::GetConfig) {
        Ok(clippin_core::ipc::Response::ConfigSnapshot { rev, toml }) => {
            clippin_core::config::from_toml(&toml)
                .ok()
                .map(|cfg| (cfg, rev))
        }
        _ => None,
    }
}

/// 面板侧字段级配置补丁：带 base_rev；冲突时取快照校验合并后重试一次。
fn send_config_patch(rev: &mut u64, patch: &str) -> Result<(), String> {
    for _ in 0..2 {
        let response = clippin_core::ipc::call(&clippin_core::ipc::Request::ApplyConfigPatch {
            base_rev: *rev,
            patch: patch.to_owned(),
        })
        .map_err(|err| err.to_string())?;
        match response {
            clippin_core::ipc::Response::ConfigApplied { rev: new_rev } => {
                *rev = new_rev;
                return Ok(());
            }
            clippin_core::ipc::Response::ConfigSnapshot { rev: cur_rev, toml } => {
                let snapshot =
                    clippin_core::config::from_toml(&toml).map_err(|err| format!("{err:#}"))?;
                let _ = clippin_core::config::merge_patch(&snapshot, patch)
                    .map_err(|err| format!("{err:#}"))?;
                *rev = cur_rev;
            }
            clippin_core::ipc::Response::Err(err) => return Err(err),
            other => return Err(format!("未预期响应: {other:?}")),
        }
    }
    Err("配置版本连续冲突".to_owned())
}

/// 单个条目这一帧的交互结果。
struct RowOut {
    clicked: bool,
    double: bool,
    hovered: bool,
    ctrl: bool,
    shift: bool,
    menu: Option<RowClick>,
    row_menu: bool,
    /// 悬停/选中时出现的按类型次动作。
    quick: Option<RowQuick>,
}

/// 行内次动作的语义；每个动作都对应真实可执行的功能。
#[derive(Debug, Clone, PartialEq, Eq)]
enum RowQuick {
    Ocr(String),
    ViewImage(String),
    Copy,
    Paste,
    Pin(i64),
    More,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowAction {
    Ocr,
    ViewImage,
    Copy,
    Paste,
    Pin,
    More,
}

/// 图片行提供「查看大图 + 置顶 + 更多」；文字/文件行保持精简「置顶 + 更多」。
fn row_actions_for(kind: ItemKind) -> &'static [(ActionId, RowAction)] {
    match kind {
        ItemKind::Image => &[
            (ActionId::FilterImage, RowAction::ViewImage),
            (ActionId::PinHistory, RowAction::Pin),
            (ActionId::More, RowAction::More),
        ],
        _ => &[
            (ActionId::PinHistory, RowAction::Pin),
            (ActionId::More, RowAction::More),
        ],
    }
}

/// 次动作按钮的命中矩形：每个 32×32 DIP，右对齐、不压标题；只返回该行实际显示的个数。
fn row_action_rects(rect: egui::Rect, count: usize) -> Vec<egui::Rect> {
    let side = Metrics::HIT_MIN;
    let n = count.min(3);
    let mut out = Vec::with_capacity(n);
    let right = rect.right() - ROW_ACTION_INSET;
    let cy = rect.center().y;
    for i in 0..n {
        let x = right - side - (n - 1 - i) as f32 * (side + ROW_ACTION_GAP);
        out.push(egui::Rect::from_min_size(
            egui::pos2(x, cy - side / 2.0),
            egui::vec2(side, side),
        ));
    }
    out
}

/// 千分位分组（参考图里的 `1,280 × 720`）。
fn format_thousands(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// 从「图片 1280×720」里拆出宽高数字对。
fn image_dims(preview: &str) -> Option<(u32, u32)> {
    let idx = preview.find('×')?;
    let parse = |s: &str| -> Option<u32> {
        let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
        digits.parse().ok()
    };
    let w = parse(&preview[..idx])?;
    let h = parse(&preview[idx + '×'.len_utf8()..])?;
    if w == 0 || h == 0 {
        return None;
    }
    Some((w, h))
}

/// 从「图片 1280×720」里拆出宽高，生成参考图风格的「1,280 × 720 · PNG」。
fn image_meta(preview: &str) -> Option<String> {
    let (w, h) = image_dims(preview)?;
    Some(format!(
        "{} × {} · PNG",
        format_thousands(w),
        format_thousands(h)
    ))
}

/// 截图精确时间戳：当天显示 `HH:MM:SS`，跨天显示 `MM-DD HH:MM`，方便区分连续多张截图。
fn format_shot_clock(ts: i64) -> String {
    let p = clippin_core::timefmt::from_unix(ts);
    let now = clippin_core::timefmt::now();
    if p.year == now.year && p.month == now.month && p.day == now.day {
        format!("{:02}:{:02}:{:02}", p.hour, p.minute, p.second)
    } else {
        format!("{:02}-{:02} {:02}:{:02}", p.month, p.day, p.hour, p.minute)
    }
}

/// 绘制自定义背景图（等比裁切铺满 + 自动对比度磨砂保护层，确保文字对比度 >= 4.5:1）。
impl PanelApp {
    fn paint_panel_wallpaper(
        &mut self,
        ui: &egui::Ui,
        root: egui::Rect,
        p: &theme::Palette,
    ) -> bool {
        let raw_path = self.config.panel_bg_image.trim().to_owned();
        if raw_path.is_empty() {
            self.bg_tex = None;
            return false;
        }
        let need_load = match &self.bg_tex {
            Some((cached_path, _)) => cached_path != &raw_path,
            None => true,
        };
        if need_load {
            let loaded = std::fs::read(&raw_path)
                .ok()
                .and_then(|bytes| image::load_from_memory(&bytes).ok())
                .map(|img| {
                    let scaled = if img.width() > 1280 || img.height() > 1280 {
                        img.thumbnail(1280, 1280)
                    } else {
                        img
                    };
                    let rgba = scaled.to_rgba8();
                    let ci = egui::ColorImage::from_rgba_unmultiplied(
                        [rgba.width() as usize, rgba.height() as usize],
                        rgba.as_raw(),
                    );
                    ui.ctx().load_texture(
                        format!("panel-bg:{raw_path}"),
                        ci,
                        egui::TextureOptions::LINEAR,
                    )
                });
            self.bg_tex = Some((raw_path, loaded));
        }
        let Some((_, Some(tex))) = &self.bg_tex else {
            return false;
        };
        let nat = tex.resolution_vec2();
        let rw = root.width().max(1.0);
        let rh = root.height().max(1.0);
        // aspect-fill (cover) 裁剪 UV，绝不拉伸变形
        let scale = (rw / nat.x.max(1.0)).max(rh / nat.y.max(1.0));
        let vis_w = rw / (nat.x.max(1.0) * scale);
        let vis_h = rh / (nat.y.max(1.0) * scale);
        let u0 = (1.0 - vis_w) * 0.5;
        let v0 = (1.0 - vis_h) * 0.5;
        let uv = egui::Rect::from_min_max(
            egui::pos2(u0.clamp(0.0, 1.0), v0.clamp(0.0, 1.0)),
            egui::pos2((u0 + vis_w).clamp(0.0, 1.0), (v0 + vis_h).clamp(0.0, 1.0)),
        );
        ui.painter().image(tex.id(), root, uv, egui::Color32::WHITE);
        // 自动叠加高可读性磨砂遮罩：显现度越高遮罩越浅，上限 85% 以始终维持清晰可读
        let vis_pct = self.config.panel_bg_image_opacity.clamp(5, 85) as f32 / 100.0;
        let scrim_alpha = ((1.0 - vis_pct) * 255.0).round().clamp(38.0, 245.0) as u8;
        let scrim = egui::Color32::from_rgba_unmultiplied(
            p.card.r(),
            p.card.g(),
            p.card.b(),
            scrim_alpha,
        );
        ui.painter().rect_filled(root, 0.0, scrim);
        true
    }
}

/// 三次缓出曲线（Win11 Fluent Flyout 弹出节奏：快起轻落）。
pub(crate) fn ease_out_cubic(t: f32) -> f32 {
    let x = 1.0 - t.clamp(0.0, 1.0);
    1.0 - x * x * x
}

/// 生成外观签名：主题、字号、强调色、背景色任一变化即刷新 egui 视觉样式。
fn look_signature(cfg: &Config) -> String {
    format!(
        "{}|{:.1}|{}|{}",
        cfg.theme, cfg.panel_font_size, cfg.theme_accent, cfg.panel_bg_color
    )
}

fn wheel_unit_to_notches(unit: egui::MouseWheelUnit, delta_y: f32) -> f32 {
    match unit {
        egui::MouseWheelUnit::Line => delta_y / 3.0,
        egui::MouseWheelUnit::Point => delta_y / 50.0,
        egui::MouseWheelUnit::Page => delta_y,
    }
}

fn wheel_notches_to_zoom(notches: f32) -> Option<f32> {
    if notches.abs() < 0.01 {
        return None;
    }
    Some(1.07_f32.powf(notches.clamp(-3.0, 3.0)))
}

/// 图片预览窗口单次滚轮缩放系数：只消费离散 `Event::MouseWheel`，每格约 7% 平滑缩放。
/// 彻底修复之前按 `smooth_scroll_delta` 每帧叠乘导致一格滚轮暴涨 5 倍的问题。
pub(crate) fn wheel_zoom_factor(events: &[egui::Event]) -> Option<f32> {
    let mut notches = 0.0_f32;
    for ev in events {
        if let egui::Event::MouseWheel { unit, delta, .. } = ev {
            notches += wheel_unit_to_notches(*unit, delta.y);
        }
    }
    wheel_notches_to_zoom(notches)
}

/// 按本地自然日（YYYY-MM-DD）为图片条目分配每日递增顺序编号（1, 2, 3…）。
pub(crate) fn compute_daily_shot_numbers(items: &[ClipItem]) -> HashMap<i64, usize> {
    let mut by_day: HashMap<(i64, u32, u32), Vec<(i64, i64)>> = HashMap::new();
    for it in items {
        if it.kind == ItemKind::Image {
            let p = clippin_core::timefmt::from_unix(it.created_at);
            by_day
                .entry((p.year, p.month, p.day))
                .or_default()
                .push((it.created_at, it.id));
        }
    }
    let mut out = HashMap::new();
    for (_, mut list) in by_day {
        list.sort_by_key(|&(ts, id)| (ts, id));
        for (idx, &(_, id)) in list.iter().enumerate() {
            out.insert(id, idx + 1);
        }
    }
    out
}

/// 按设置多选的 2~3 个字段生成剪贴板截图条目的标题与副标题（支持每日自动编号 截图1/截图2…）。
pub(crate) fn row_texts_with_fields(
    item: &ClipItem,
    fields: &[String],
    daily_num: Option<usize>,
) -> (String, String) {
    let when = ago(item.created_at);
    let src = item
        .source_app
        .as_deref()
        .map(|s| s.trim().trim_end_matches(".exe").trim_end_matches(".EXE"))
        .filter(|s| !s.is_empty());
    if item.kind != ItemKind::Image {
        let title = item.preview.replace(['\n', '\r'], " ");
        let meta = match src {
            Some(app) => format!("{} · {app} · {when}", item.kind.label()),
            None => format!("{} · {when}", item.kind.label()),
        };
        return (title, meta);
    }

    let p = clippin_core::timefmt::from_unix(item.created_at);
    let now = clippin_core::timefmt::now();
    let is_today = p.year == now.year && p.month == now.month && p.day == now.day;
    let clock = format_shot_clock(item.created_at);
    let dims = image_dims(&item.preview)
        .map(|(w, h)| format!("{}×{}", format_thousands(w), format_thousands(h)));
    let size_str = (item.size > 0).then(|| human_size(item.size));
    let ratio_str = ratio_of(&item.preview).map(str::to_owned);

    let mut chosen: Vec<String> = Vec::new();
    for f in fields.iter().take(3) {
        let val = match f.as_str() {
            "daily_seq" => {
                let n = daily_num.unwrap_or(1);
                if is_today {
                    Some(if is_en() {
                        format!("Shot {n}")
                    } else {
                        format!("截图{n}")
                    })
                } else if is_en() {
                    Some(format!("{:02}-{:02} Shot {n}", p.month, p.day))
                } else {
                    Some(format!("{:02}-{:02} 截图{n}", p.month, p.day))
                }
            }
            "time" => Some(clock.clone()),
            "dims" => dims.clone(),
            "source" => src.map(str::to_owned),
            "size" => size_str.clone(),
            "ratio" => ratio_str.clone(),
            _ => None,
        };
        if let Some(v) = val {
            if !chosen.contains(&v) {
                chosen.push(v);
            }
        }
    }
    if chosen.is_empty() {
        chosen.push(tr("区域截图", "Screenshot").to_owned());
        chosen.push(clock);
    }

    // 前 2 项放标题行（如「截图3 · 14:23:05」），第 3 项 + PNG + 相对时间放副标题行
    let split = chosen.len().min(2);
    let title = chosen[..split].join(" · ");
    let mut meta_parts: Vec<String> = chosen[split..].to_vec();
    meta_parts.push("PNG".to_owned());
    meta_parts.push(when);
    (title, meta_parts.join(" · "))
}

/// 按设置项 `image_title_style` 生成列表行的标题与副标题（保留供旧测试兼容）。
#[allow(dead_code)]
fn row_texts_with_style(item: &ClipItem, style: &str) -> (String, String) {
    let when = ago(item.created_at);
    let src = item
        .source_app
        .as_deref()
        .map(|s| s.trim().trim_end_matches(".exe").trim_end_matches(".EXE"))
        .filter(|s| !s.is_empty());
    match item.kind {
        ItemKind::Image => {
            let clock = format_shot_clock(item.created_at);
            let dims = image_dims(&item.preview);
            let size_str = (item.size > 0).then(|| human_size(item.size));
            match style.to_ascii_lowercase().as_str() {
                "simple" => {
                    let title = "区域截图".to_owned();
                    let meta =
                        image_meta(&item.preview).unwrap_or_else(|| format!("图片 · {when}"));
                    (title, meta)
                }
                "source_time" => {
                    let title = match src {
                        Some(app) => format!("{app} 截图 · {clock}"),
                        None => format!("区域截图 · {clock}"),
                    };
                    let mut parts = Vec::new();
                    if let Some((w, h)) = dims {
                        parts.push(format!("{} × {}", format_thousands(w), format_thousands(h)));
                    }
                    parts.push("PNG".to_owned());
                    if let Some(sz) = size_str {
                        parts.push(sz);
                    }
                    parts.push(when);
                    (title, parts.join(" · "))
                }
                "size_ratio" => {
                    let title = match (dims, ratio_of(&item.preview)) {
                        (Some((w, h)), Some(r)) => {
                            format!("截图 {}×{} ({r})", format_thousands(w), format_thousands(h))
                        }
                        (Some((w, h)), None) => {
                            format!("截图 {}×{}", format_thousands(w), format_thousands(h))
                        }
                        _ => format!("区域截图 · {clock}"),
                    };
                    let mut parts = vec![clock, "PNG".to_owned()];
                    if let Some(sz) = size_str {
                        parts.push(sz);
                    }
                    parts.push(when);
                    (title, parts.join(" · "))
                }
                // 默认 "time_size"：截图 20:18:05 · 1,920×1,080
                _ => {
                    let title = match dims {
                        Some((w, h)) => format!(
                            "截图 {clock} · {}×{}",
                            format_thousands(w),
                            format_thousands(h)
                        ),
                        None => format!("截图 {clock}"),
                    };
                    let mut parts = Vec::new();
                    if let Some(app) = src {
                        parts.push(app.to_owned());
                    } else {
                        parts.push("PNG".to_owned());
                    }
                    if let Some(sz) = size_str {
                        parts.push(sz);
                    }
                    parts.push(when);
                    (title, parts.join(" · "))
                }
            }
        }
        _ => {
            let title = item.preview.replace(['\n', '\r'], " ");
            let meta = match src {
                Some(app) => format!("{} · {app} · {when}", item.kind.label()),
                None => format!("{} · {when}", item.kind.label()),
            };
            (title, meta)
        }
    }
}

/// 兼容默认「简洁名称」模式的列表行文案（单元测试直接引用）。
#[cfg(test)]
fn row_texts(item: &ClipItem) -> (String, String) {
    row_texts_with_style(item, "simple")
}

/// 行菜单/右键菜单的共用内容。
/// 文字：粘贴/复制/置顶/删除；图片：贴图/另存为/识别文字/收藏到表情包/置顶/删除；
/// 文件：粘贴/复制/复制路径/置顶/删除。
fn row_menu_items(
    ui: &mut egui::Ui,
    pinned: bool,
    id: i64,
    kind: ItemKind,
    blob_path: Option<&str>,
) -> Option<RowClick> {
    ui.set_width(MENU_W);
    let mut picked = None;
    if menu_row(ui, icons::CLIPBOARD, tr("粘贴", "Paste")) {
        picked = Some(RowClick::Paste);
        ui.close();
    }
    if menu_row(ui, icons::COPY, tr("复制", "Copy")) {
        picked = Some(RowClick::Copy);
        ui.close();
    }
    if kind == ItemKind::Files && menu_row(ui, icons::FOLDER, tr("复制路径", "Copy Path")) {
        picked = Some(RowClick::CopyPath);
        ui.close();
    }
    // 图片专属：查看大图 / 贴到屏幕 / 另存为 / 识别文字 / 收藏到表情包
    if kind == ItemKind::Image {
        if let Some(path) = blob_path.filter(|p| !p.is_empty()) {
            if menu_row(ui, icons::IMAGE, tr("查看大图（预览窗口）", "View Image")) {
                picked = Some(RowClick::ViewImage(path.to_owned()));
                ui.close();
            }
            if menu_row(
                ui,
                clippin_ui_kit::IconId::PinWindow.code(),
                tr("贴到屏幕（贴图）", "Pin to Screen"),
            ) {
                picked = Some(RowClick::PinWindow(path.to_owned()));
                ui.close();
            }
            if menu_row(ui, icons::SAVE, tr("另存为…", "Save As…")) {
                picked = Some(RowClick::SaveAs(path.to_owned()));
                ui.close();
            }
            if menu_row(ui, clippin_ui_kit::IconId::Ocr.code(), tr("识别文字（OCR）", "OCR Text")) {
                picked = Some(RowClick::Ocr(path.to_owned()));
                ui.close();
            }
            if menu_row(ui, icons::COLLECTION, tr("收藏到表情包", "Save to Emoji Pack")) {
                picked = Some(RowClick::CollectEmoji(path.to_owned()));
                ui.close();
            }
        }
    }
    let pin_text = if pinned {
        tr("取消置顶", "Unpin")
    } else {
        tr("置顶", "Pin")
    };
    if menu_row(ui, icons::PIN, pin_text) {
        picked = Some(RowClick::Pin(id));
        ui.close();
    }
    if menu_row(ui, icons::TRASH, tr("删除", "Delete")) {
        picked = Some(RowClick::Delete(id));
        ui.close();
    }
    ui.separator();
    if menu_row(ui, icons::GEAR, tr("设置…", "Settings…")) {
        picked = Some(RowClick::Settings);
        ui.close();
    }
    picked
}

fn load_texture(ctx: &egui::Context, path: &str) -> Option<egui::TextureHandle> {
    let bytes = thumb_bytes(path)?;
    let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).ok()?;
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    Some(ctx.load_texture(path, color, egui::TextureOptions::LINEAR))
}

/// 悬浮放大预览高清纹理（从原图加载并限幅至 1280px 以内，清晰无锯齿）。
fn load_preview_texture(ctx: &egui::Context, path: &str) -> Option<egui::TextureHandle> {
    let raw = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&raw).ok()?;
    let scaled = if img.width() > 1280 || img.height() > 1280 {
        img.thumbnail(1280, 1280)
    } else {
        img
    };
    let rgba = scaled.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    Some(ctx.load_texture(
        format!("quicklook:{path}"),
        color,
        egui::TextureOptions::LINEAR,
    ))
}

/// 检查 Alt 键是否按下（兼容窗口内无鼠标移动时的即时按住检测）。
fn win_alt_down() -> bool {
    unsafe {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_MENU};
        (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0
    }
}

/// 计算悬浮预览窗口位置：优先紧贴剪贴板面板右侧，右侧不够放自动翻到左侧，绝不越出工作区。
fn place_quicklook_beside(panel_outer: egui::Rect, size: (f32, f32)) -> (f32, f32) {
    let gap = 10.0;
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let monitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let (wl, wt, wr, wb) = if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
        let scale = monitor_scale(monitor);
        let w = info.rcWork;
        (
            w.left as f32 / scale,
            w.top as f32 / scale,
            w.right as f32 / scale,
            w.bottom as f32 / scale,
        )
    } else {
        (0.0, 0.0, 1920.0, 1040.0)
    };
    let right_x = panel_outer.right() + gap;
    let left_x = panel_outer.left() - size.0 - gap;
    let x = if right_x + size.0 <= wr - 8.0 {
        right_x
    } else if left_x >= wl + 8.0 {
        left_x
    } else {
        (wr - size.0 - 8.0).max(wl + 8.0)
    };
    let y = panel_outer
        .top()
        .clamp(wt + 8.0, (wb - size.1 - 8.0).max(wt + 8.0));
    (x, y)
}

/// 缩略图缓存：第一次见某张图就把 360px 的小图落到 `thumbs/`，
/// 之后开面板只读小图——4K 截图每次现解 30MB 会把首屏拖成幻灯片。
fn thumb_bytes(blob: &str) -> Option<Vec<u8>> {
    let src_path = std::path::Path::new(blob);
    let stem = src_path.file_stem()?.to_string_lossy().into_owned();
    let dir = clippin_core::paths::data_dir().join("thumbs");
    let cached = dir.join(format!("{stem}.png"));
    if let Ok(bytes) = std::fs::read(&cached) {
        if !bytes.is_empty() {
            return Some(bytes);
        }
    }
    let raw = std::fs::read(src_path).ok()?;
    let img = image::load_from_memory_with_format(&raw, image::ImageFormat::Png).ok()?;
    let thumb = img.thumbnail(360, 360);
    let mut out = std::io::Cursor::new(Vec::new());
    thumb.write_to(&mut out, image::ImageFormat::Png).ok()?;
    let bytes = out.into_inner();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&cached, &bytes);
    Some(bytes)
}

fn ago(ts: i64) -> String {
    let delta = clippin_core::db::now_ts() - ts;
    if is_en() {
        if delta < 60 {
            "Just now".to_owned()
        } else if delta < 3600 {
            format!("{}m ago", delta / 60)
        } else if delta < 86_400 {
            format!("{}h ago", delta / 3600)
        } else {
            format!("{}d ago", delta / 86_400)
        }
    } else if delta < 60 {
        "刚刚".to_owned()
    } else if delta < 3600 {
        format!("{} 分钟前", delta / 60)
    } else if delta < 86_400 {
        format!("{} 小时前", delta / 3600)
    } else {
        format!("{} 天前", delta / 86_400)
    }
}

// ---------------------------------------------------------------- 表情包页

/// 内置 Unicode 表情（写进剪贴板由系统渲染成彩色，不占磁盘也不模糊）。
const BUILTIN_EMOJI: &[&str] = &[
    "😀", "😄", "😁", "😆", "😅", "🤣", "😂", "🙂", "🙃", "😉", "😊", "😍", "🥰", "😘", "😗",
    "😚", "😙", "😋", "😛", "😜", "🤪", "😝", "🤑", "🤗", "🤭", "🤫", "🤔", "🤐", "🤨", "😐",
    "😑", "😶", "😏", "😒", "🙄", "😬", "😌", "😔", "😪", "🤤", "😴", "😷", "🤒", "🤕", "🤢",
    "🤮", "🥵", "🥶", "😵", "🤯", "🤠", "🥳", "😎", "🤓", "🧐", "😕", "😟", "🙁", "😮", "😯",
    "😲", "😳", "🥺", "😦", "😧", "😨", "😰", "😥", "😢", "😭", "😱", "😖", "😣", "😞", "😓",
    "😩", "😫", "🥱", "😤", "😡", "😠", "🤬", "😈", "💀", "💩", "🤡", "👻", "👽", "🤖", "😺",
    "😸", "😹", "😻", "😼", "😽", "🙀", "😿", "😾", "👍", "👎", "👏", "🙏", "💪", "👌", "✌",
    "🤝", "❤", "💔", "💯", "🔥", "✨", "🎉", "🎊", "🌹", "🍺", "☕", "🍉", "🌙", "⭐", "✅",
    "❌", "❓", "❗", "💡",
];

impl PanelApp {
    /// 表情包 / 收藏图库：圆角卡片网格，左键复制、右键删除，
    /// 顶部支持「从剪贴板添加」「导入文件夹」「打开目录」。
    fn builtin_emoji_ui(&mut self, ui: &mut egui::Ui) {
        // 内置表情走 Unicode 文本：写进剪贴板由系统渲染成彩色。
        // 和其它剪贴板项一致：单击选中、双击/回车直接粘进输入框。
        let p = theme::current(ui);
        let accent = p.accent;
        let card = p.bg;
        let dim = p.weak;
        let avail = ui.available_width();
        let cols = ((avail + 6.0) / 46.0).floor().max(6.0) as usize;
        self.emoji_grid_cols = cols;
        let gap = 6.0;
        let cell = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).max(34.0);

        // 纯键盘方向键游走内置表情网格
        let total = BUILTIN_EMOJI.len();
        if total > 0 {
            let mut moved = false;
            if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)) {
                self.emoji_cursor = (self.emoji_cursor + 1).min(total - 1);
                moved = true;
            }
            if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)) {
                self.emoji_cursor = self.emoji_cursor.saturating_sub(1);
                moved = true;
            }
            if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                self.emoji_cursor = (self.emoji_cursor + cols).min(total - 1);
                moved = true;
            }
            if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                self.emoji_cursor = self.emoji_cursor.saturating_sub(cols);
                moved = true;
            }
            if moved || self.emoji_pick.is_none() {
                self.sync_emoji_pick();
            }
        }

        let mut paste_now: Option<String> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height((ui.available_height() - 22.0).max(80.0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                let rows = BUILTIN_EMOJI.len().div_ceil(cols);
                for row in 0..rows {
                    ui.horizontal(|ui| {
                        for col in 0..cols {
                            let Some(emoji) = BUILTIN_EMOJI.get(row * cols + col) else {
                                continue;
                            };
                            let (rect, resp) = ui
                                .allocate_exact_size(egui::vec2(cell, cell), egui::Sense::click());
                            let selected = matches!(
                                &self.emoji_pick,
                                Some(EmojiPick::Text(s)) if s == emoji
                            );
                            let fill = if selected {
                                p.sel
                            } else if resp.hovered() {
                                p.hover
                            } else {
                                card
                            };
                            ui.painter().rect_filled(rect, 9.0, fill);
                            if selected {
                                ui.painter().rect_stroke(
                                    rect,
                                    9.0,
                                    egui::Stroke::new(1.5, accent),
                                    egui::StrokeKind::Inside,
                                );
                            } else if !resp.hovered() {
                                ui.painter().rect_stroke(
                                    rect,
                                    9.0,
                                    egui::Stroke::new(1.0, p.line),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                emoji,
                                egui::FontId::new(24.0, egui::FontFamily::Name("emoji".into())),
                                p.text,
                            );
                            if resp.clicked() {
                                self.emoji_pick = Some(EmojiPick::Text((*emoji).to_owned()));
                            }
                            if resp.double_clicked() {
                                paste_now = Some((*emoji).to_owned());
                            }
                        }
                    });
                }
            });

        // 回车粘贴当前选中的内置表情。
        let b_paste = crate::keys::parse(&self.config.key_paste).or_else(|| crate::keys::parse("Enter"));
        if b_paste.is_some_and(|b| crate::keys::pressed(ui.ctx(), &b)) {
            if let Some(EmojiPick::Text(text)) = &self.emoji_pick {
                paste_now = Some(text.clone());
            }
        }

        if let Some(emoji) = paste_now {
            self.paste_emoji_content(paste::EmojiContent::Text(&emoji));
        }

        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(
                    self.emoji_msg.clone().unwrap_or_else(|| {
                        if is_en() {
                            format!("{} built-in emoji · Double-click / Enter to paste", BUILTIN_EMOJI.len())
                        } else {
                            format!("内置 {} 个表情，双击/回车粘贴", BUILTIN_EMOJI.len())
                        }
                    }),
                )
                .size(11.5)
                .color(dim),
            );
        });
    }

    /// 表情包 / 收藏图库：直接在当前面板的列表区域内切换展示，
    /// 不新开页面、不隐藏顶栏筛选和底部快捷键条。
    fn emoji_inline(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = theme::current(ui);
        let card = p.bg;
        let line = p.line;
        let _text = p.text;
        let dim = p.weak;
        let accent = p.accent;
        if self.emoji_items.is_empty() {
            self.emoji_items = clippin_core::emoji::list();
        }
        // Space 键在「内置表情 / 收藏表情」间快速切换（无需鼠标）
        if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space)) {
            self.emoji_tab = if self.emoji_tab == 0 { 1 } else { 0 };
            self.emoji_cursor = 0;
            self.sync_emoji_pick();
        }

        // ---- 顶部子分组（内置 Emoji / 收藏表情）+ 操作
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.spacing_mut().button_padding = egui::vec2(10.0, 0.0);
            for (tab, name) in [
                (0u8, tr("内置表情", "Emoji")),
                (1u8, tr("收藏表情", "Saved")),
            ] {
                let on = self.emoji_tab == tab;
                let label = if on {
                    icons::bold_text(name, 12.5, accent)
                } else {
                    egui::RichText::new(name).size(12.5).color(dim)
                };
                let b = egui::Button::new(label)
                    .fill(if on {
                        p.sel
                    } else {
                        egui::Color32::TRANSPARENT
                    })
                    .stroke(egui::Stroke::NONE)
                    .corner_radius(7.0)
                    .min_size(egui::vec2(0.0, 28.0));
                if ui.add(b).clicked() {
                    self.emoji_tab = tab;
                    self.emoji_msg = None;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::icon_button(ui, icons::FOLDER, tr("打开表情包目录", "Open Emoji Folder")).clicked() {
                    let _ = clippin_core::shell::open_path(&clippin_core::emoji::dir());
                }
                if icons::icon_button(ui, icons::IMAGE, tr("导入文件夹", "Import Folder")).clicked() {
                    let hwnd = clippin_core::shell::foreground_window();
                    if let Some(dir) = clippin_core::shell::pick_folder(
                        hwnd,
                        tr("选择表情包文件夹", "Select Emoji Folder"),
                    ) {
                        match clippin_core::emoji::import_folder(&dir, self.config.emoji_max_px) {
                            Ok(n) => {
                                self.emoji_items = clippin_core::emoji::list();
                                self.emoji_tab = 1;
                                self.emoji_msg = Some(if is_en() {
                                    format!("Imported {n} images")
                                } else {
                                    format!("已导入 {n} 张")
                                });
                            }
                            Err(err) => {
                                self.emoji_msg = Some(format!("{}: {err}", tr("导入失败", "Import failed")));
                            }
                        }
                    }
                }
                if icons::icon_button(
                    ui,
                    icons::CLIPBOARD,
                    tr("把剪贴板里的图片存成表情", "Save clipboard image as emoji"),
                )
                .clicked()
                {
                    match clippin_core::clipboard::read_image_png() {
                        Some((bytes, _w, _h)) => {
                            let max = if self.config.emoji_auto_compress {
                                self.config.emoji_max_px
                            } else {
                                u32::MAX
                            };
                            match clippin_core::emoji::import_png(&bytes, max, None) {
                                Ok(_) => {
                                    self.emoji_items = clippin_core::emoji::list();
                                    self.emoji_tab = 1;
                                    self.emoji_msg = Some(tr("已从剪贴板添加", "Added from clipboard").to_owned());
                                }
                                Err(err) => {
                                    self.emoji_msg = Some(format!("{}: {err}", tr("添加失败", "Add failed")));
                                }
                            }
                        }
                        None => self.emoji_msg = Some(tr("剪贴板里没有图片", "No image in clipboard").to_owned()),
                    }
                }
            });
        });

        ui.add_space(8.0);

        if self.emoji_tab == 0 {
            self.builtin_emoji_ui(ui);
            return;
        }

        if self.emoji_items.is_empty() {
            let rect = ui.available_rect_before_wrap();
            ui.painter().rect_filled(rect.shrink(2.0), 10.0, card);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                tr(
                    "还没有表情\n把图片拖进来、从剪贴板添加，或用截图工具栏的「收藏」按钮",
                    "No saved stickers yet\nDrop images here, add from clipboard, or save from screenshot toolbar",
                ),
                egui::FontId::proportional(13.0),
                dim,
            );
            return;
        }

        // ---- 网格（支持方向键纯键盘游走 + 回车粘贴）
        let avail = ui.available_width();
        let cols = ((avail + 8.0) / 96.0).floor().max(2.0) as usize;
        self.emoji_grid_cols = cols;
        let gap = 8.0;
        let cell = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).max(56.0);
        let total = self.emoji_items.len();
        if total > 0 {
            let mut moved = false;
            if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)) {
                self.emoji_cursor = (self.emoji_cursor + 1).min(total - 1);
                moved = true;
            }
            if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)) {
                self.emoji_cursor = self.emoji_cursor.saturating_sub(1);
                moved = true;
            }
            if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                self.emoji_cursor = (self.emoji_cursor + cols).min(total - 1);
                moved = true;
            }
            if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                self.emoji_cursor = self.emoji_cursor.saturating_sub(cols);
                moved = true;
            }
            if moved || !matches!(self.emoji_pick, Some(EmojiPick::Image(_))) {
                self.sync_emoji_pick();
            }
        }

        let mut paste_now: Option<std::path::PathBuf> = None;
        let mut delete_now: Option<std::path::PathBuf> = None;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height((ui.available_height() - 24.0).max(60.0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                let rows = self.emoji_items.len().div_ceil(cols);
                for row in 0..rows {
                    ui.horizontal(|ui| {
                        for col in 0..cols {
                            let idx = row * cols + col;
                            let Some(item) = self.emoji_items.get(idx).cloned() else {
                                continue;
                            };
                            let (rect, resp) = ui
                                .allocate_exact_size(egui::vec2(cell, cell), egui::Sense::click());
                            let selected = matches!(
                                &self.emoji_pick,
                                Some(EmojiPick::Image(p)) if p == &item.path
                            );
                            // 浅底圆角格 + 细边（键盘/点击选中态给强调蓝框）
                            let fill = if selected || resp.hovered() { p.sel } else { card };
                            ui.painter().rect_filled(rect, 10.0, fill);
                            if selected {
                                ui.painter().rect_stroke(
                                    rect,
                                    10.0,
                                    egui::Stroke::new(1.5, accent),
                                    egui::StrokeKind::Inside,
                                );
                            } else if !resp.hovered() {
                                ui.painter().rect_stroke(
                                    rect,
                                    10.0,
                                    egui::Stroke::new(1.0, line),
                                    egui::StrokeKind::Inside,
                                );
                            }

                            // 纹理按需加载
                            let tex =
                                self.emoji_tex.entry(item.path.clone()).or_insert_with(|| {
                                    let (rgba, w, h) = clippin_core::emoji::load_rgba(&item.path)
                                        .unwrap_or_else(|| (vec![0, 0, 0, 0], 1, 1));
                                    let img = egui::ColorImage::from_rgba_unmultiplied(
                                        [w as usize, h as usize],
                                        &rgba,
                                    );
                                    ctx.load_texture(
                                        item.path.to_string_lossy(),
                                        img,
                                        egui::TextureOptions::LINEAR,
                                    )
                                });
                            let inner = rect.shrink(8.0);
                            let native = tex.resolution_vec2();
                            let k = (inner.width() / native.x)
                                .min(inner.height() / native.y)
                                .min(1.0);
                            let size = native * k;
                            let dst = egui::Rect::from_center_size(inner.center(), size);
                            ui.painter().with_clip_rect(inner).image(
                                tex.id(),
                                dst,
                                egui::Rect::from_min_max(
                                    egui::pos2(0.0, 0.0),
                                    egui::pos2(1.0, 1.0),
                                ),
                                egui::Color32::WHITE,
                            );

                            if resp.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    10.0,
                                    egui::Color32::from_rgba_unmultiplied(26, 115, 232, 16),
                                );
                                // 角落的小删除点
                                let x = egui::Rect::from_center_size(
                                    egui::pos2(rect.right() - 13.0, rect.top() + 13.0),
                                    egui::vec2(16.0, 16.0),
                                );
                                ui.painter().circle_filled(
                                    x.center(),
                                    8.0,
                                    egui::Color32::from_rgba_unmultiplied(0, 0, 0, 40),
                                );
                                ui.painter().text(
                                    x.center(),
                                    egui::Align2::CENTER_CENTER,
                                    icons::X_LG.to_string(),
                                    icons::font(11.0),
                                    egui::Color32::WHITE,
                                );
                            }

                            let tip = format!(
                                "{}  ·  {}×{}  ·  {}",
                                item.name,
                                item.w,
                                item.h,
                                if item.bytes >= 1024 {
                                    format!("{} KB", item.bytes / 1024)
                                } else {
                                    format!("{} B", item.bytes)
                                }
                            );
                            let resp = resp.on_hover_text(tip);
                            if resp.clicked() {
                                if resp.hover_pos().is_some_and(|pos| {
                                    pos.x > rect.right() - 22.0 && pos.y < rect.top() + 22.0
                                }) {
                                    delete_now = Some(item.path.clone());
                                } else {
                                    self.emoji_pick =
                                        Some(EmojiPick::Image(item.path.clone()));
                                }
                            }
                            if resp.double_clicked() {
                                paste_now = Some(item.path.clone());
                            }
                            if resp.secondary_clicked() {
                                delete_now = Some(item.path.clone());
                            }
                        }
                    });
                }
                ui.add_space(4.0);
            });

        // 回车粘贴当前选中的收藏表情（图片走 SystemClipboard 的 write_image_file）。
        let b_paste = crate::keys::parse(&self.config.key_paste)
            .or_else(|| crate::keys::parse("Enter"));
        if b_paste.is_some_and(|b| crate::keys::pressed(&ctx, &b)) {
            if let Some(EmojiPick::Image(path)) = &self.emoji_pick {
                paste_now = Some(path.clone());
            }
        }

        if let Some(path) = paste_now {
            self.paste_emoji_content(paste::EmojiContent::Image(
                &path.to_string_lossy(),
            ));
        }
        if let Some(path) = delete_now {
            match clippin_core::emoji::remove(&path) {
                Ok(_) => {
                    self.emoji_tex.remove(&path);
                    self.emoji_items = clippin_core::emoji::list();
                    self.emoji_msg = Some(tr("已删除", "Deleted").to_owned());
                }
                Err(err) => {
                    self.emoji_msg = Some(format!("{}: {err}", tr("删除失败", "Delete failed")));
                }
            }
        }

        // ---- 拖入图片：直接入库
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            let max = if self.config.emoji_auto_compress {
                self.config.emoji_max_px
            } else {
                u32::MAX
            };
            let mut n = 0;
            for p in dropped {
                if clippin_core::emoji::import_path(&p, max).is_ok() {
                    n += 1;
                }
            }
            self.emoji_items = clippin_core::emoji::list();
            self.emoji_msg = Some(if is_en() {
                format!("Added {n} dropped images")
            } else {
                format!("已拖入 {n} 张")
            });
        }

        // ---- 底部提示
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let msg = self.emoji_msg.clone().unwrap_or_else(|| {
                tr(
                    "左键复制 · 右键删除 · 直接把图片拖进窗口也能加",
                    "Double-click to paste · Right-click to delete · Drop images to add",
                )
                .to_owned()
            });
            let color = if self.emoji_msg.is_some() {
                accent
            } else {
                dim
            };
            ui.label(egui::RichText::new(msg).size(11.5).color(color));
        });
        let _ = line;
    }
}

/// Tab / Shift+Tab 循环切换所有 6 个分类页签（全部 → 文本 → 图片 → 文件 → 置顶 → 表情 → 全部）。
fn next_filter_tab(cur: Filter, forward: bool) -> Filter {
    const CYCLE: [Filter; 6] = [
        Filter::All,
        Filter::Text,
        Filter::Image,
        Filter::Files,
        Filter::Pinned,
        Filter::Emoji,
    ];
    let idx = CYCLE.iter().position(|f| *f == cur).unwrap_or(0);
    let next = if forward {
        (idx + 1) % CYCLE.len()
    } else {
        (idx + CYCLE.len() - 1) % CYCLE.len()
    };
    CYCLE[next]
}

#[cfg(test)]
mod view_tests {
    use super::*;
    use clippin_ui_kit::{action, ActionId, Contrast, Role, Theme};

    #[test]
    fn view_top_bar_actions_follow_shared_table() {
        let top = [ActionId::Search, ActionId::Layout, ActionId::More];
        let mut icons = Vec::new();
        for id in top {
            let entry = action(id);
            assert_eq!(entry.id, id);
            assert!(!entry.zh.is_empty());
            assert!(!entry.icon.name().is_empty());
            assert!(!icons.contains(&entry.icon), "重复图标 {:?}", entry.icon);
            icons.push(entry.icon);
        }
        assert_eq!(icons.len(), 3);
    }

    #[test]
    fn view_filter_row_matches_five_filters_and_separate_entries() {
        let labels: Vec<&str> = LIST_FILTERS.iter().map(|f| f.label()).collect();
        assert_eq!(labels, ["全部", "文本", "图片", "文件", "置顶"]);
        assert_eq!(
            Filter::Image.query_plan(),
            (Some(vec![ItemKind::Image]), false, false)
        );
        assert_eq!(
            Filter::Files.query_plan(),
            (Some(vec![ItemKind::Files]), false, false)
        );
        assert_eq!(Filter::Pinned.query_plan(), (None, true, false));
        // 表情/图库是面板内切换的入口，不参与 SQL 类型过滤
        assert!(Filter::Emoji.query_plan().2);
        assert_eq!(Filter::Emoji.action_id(), ActionId::Gallery);
        assert_ne!(Filter::Image.icon(), Filter::Files.icon());
        // Tab 循环跳过入口；默认次行只有 5 个类型筛选
        assert_eq!(LIST_FILTERS.len(), 5);
        assert!(LIST_FILTERS.iter().all(|f| *f != Filter::Emoji));
    }

    #[test]
    fn view_list_row_thumb_and_actions_fit_metrics() {
        assert_eq!(Metrics::LIST_ROW_H, 56.0);
        assert_eq!(Metrics::THUMB, 40.0);
        assert_eq!(Metrics::FONT_BODY, 14.0);
        assert_eq!(Metrics::FONT_SECONDARY, 12.0);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(480.0, 56.0));
        let actions = row_action_rects(rect, 3);
        assert_eq!(actions.len(), 3);
        for (i, a) in actions.iter().enumerate() {
            assert!(a.width() >= Metrics::HIT_MIN && a.height() >= Metrics::HIT_MIN);
            assert!(rect.contains_rect(*a), "动作 {i} 超出行范围");
        }
        for i in 0..2 {
            assert!(!actions[i].intersects(actions[i + 1]), "次动作命中区重叠");
        }
        // 不与左侧 40 缩略图重叠（缩略图从 x=10 到 x=50）
        let thumb = egui::Rect::from_min_size(egui::pos2(10.0, 8.0), egui::vec2(40.0, 40.0));
        for a in &actions {
            assert!(!a.intersects(thumb));
        }
        assert_eq!(
            actions[0].left(),
            actions[1].left() - Metrics::HIT_MIN - ROW_ACTION_GAP
        );
        // 单动作行（文本图钉 / 文件更多）只有一个右对齐命中区
        let one = row_action_rects(rect, 1);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].right(), rect.right() - ROW_ACTION_INSET);
    }

    #[test]
    fn view_row_secondary_actions_follow_reference_by_kind() {
        // 图片行带「查看大图 + 置顶 + 更多」，文字/文件行保持「置顶 + 更多」
        assert_eq!(
            row_actions_for(ItemKind::Image),
            &[
                (ActionId::FilterImage, RowAction::ViewImage),
                (ActionId::PinHistory, RowAction::Pin),
                (ActionId::More, RowAction::More),
            ]
        );
        let expected = &[
            (ActionId::PinHistory, RowAction::Pin),
            (ActionId::More, RowAction::More),
        ];
        for kind in [
            ItemKind::Text,
            ItemKind::Files,
            ItemKind::Html,
            ItemKind::Rtf,
        ] {
            assert_eq!(row_actions_for(kind), expected, "{kind:?}");
        }
        let icons: Vec<_> = row_actions_for(ItemKind::Image)
            .iter()
            .map(|(id, _)| action(*id).icon)
            .collect();
        assert_ne!(icons[0], icons[1], "看图与置顶图标不同");
        assert_ne!(icons[1], icons[2], "置顶与更多图标不同");
    }

    #[test]
    fn view_row_titles_and_image_meta_match_reference() {
        assert_eq!(format_thousands(720), "720");
        assert_eq!(format_thousands(1280), "1,280");
        assert_eq!(format_thousands(1234567), "1,234,567");
        assert_eq!(
            image_meta("图片 1280×720").as_deref(),
            Some("1,280 × 720 · PNG")
        );
        assert_eq!(
            image_meta("图片 420×340").as_deref(),
            Some("420 × 340 · PNG")
        );
        assert!(image_meta("没有尺寸").is_none());
        let item = |kind: ItemKind, preview: &str| ClipItem {
            id: 1,
            kind,
            preview: preview.to_owned(),
            text: None,
            source_app: Some("WeChat".to_owned()),
            size: 0,
            pinned: false,
            created_at: clippin_core::db::now_ts(),
            blob_path: None,
        };
        let (title, meta) = row_texts(&item(ItemKind::Image, "图片 1280×720"));
        assert_eq!(title, "区域截图");
        assert_eq!(meta, "1,280 × 720 · PNG");
        let (title, meta) = row_texts(&item(ItemKind::Text, "下周三下午两点，设计评审"));
        assert_eq!(title, "下周三下午两点，设计评审");
        assert!(meta.starts_with("文本 · "), "meta={meta}");
        let (title, meta) = row_texts(&item(ItemKind::Files, "产品设计规范.pdf"));
        assert_eq!(title, "产品设计规范.pdf");
        assert!(meta.starts_with("文件 · "), "meta={meta}");

        // 4 种截图标题风格均正常区分内容
        let mut shot = item(ItemKind::Image, "图片 1920×1080");
        shot.size = 245_760;
        let (t1, m1) = row_texts_with_style(&shot, "time_size");
        assert!(t1.contains("截图") && t1.contains("1,920×1,080"), "t1={t1}");
        assert!(m1.contains("WeChat") && m1.contains("240 KB"), "m1={m1}");

        let (t2, m2) = row_texts_with_style(&shot, "source_time");
        assert!(t2.starts_with("WeChat 截图"), "t2={t2}");
        assert!(m2.contains("1,920 × 1,080"), "m2={m2}");

        let (t3, _) = row_texts_with_style(&shot, "size_ratio");
        assert!(t3.contains("1,920×1,080") && t3.contains("16:9"), "t3={t3}");
    }

    #[test]
    fn view_palette_and_danger_follow_shared_roles() {
        let light = theme::palette(false);
        let dark = theme::palette(true);
        let rgb = |r: Role, t: Theme| {
            let [a, b, c] = r.rgb(t);
            egui::Color32::from_rgb(a, b, c)
        };
        assert_eq!(light.bg, rgb(Role::Base, Theme::Light));
        assert_eq!(light.card, rgb(Role::Surface, Theme::Light));
        assert_eq!(light.accent, rgb(Role::Accent, Theme::Light));
        assert_eq!(light.text, rgb(Role::TextPrimary, Theme::Light));
        assert_eq!(dark.bg, rgb(Role::Base, Theme::Dark));
        assert_eq!(dark.accent, rgb(Role::Accent, Theme::Dark));
        assert!(
            Contrast::ratio(
                Role::TextPrimary.rgb(Theme::Light),
                Role::Surface.rgb(Theme::Light)
            ) >= 4.5
        );
        // 危险色只用于错误条，不与标注色混用：界面错误使用 Danger 角色
        assert_eq!(
            rgb(Role::Danger, Theme::Light),
            egui::Color32::from_rgb(0xB4, 0x23, 0x34)
        );
    }

    #[test]
    fn popup_placement_clamps_inside_work_area_on_edges_and_negative_monitors() {
        let work = (0, 0, 1920, 1040); // 底部留 40px 任务栏
        let win = (400, 500);
        // 1) 光标靠近右下角：自动向左、向上翻转，绝不越界或半遮挡
        let (x, y) = place_popup_in_work_area((1900, 1020), work, win, 12);
        assert!(x >= work.0 + 12 && x + win.0 <= work.2 - 12, "x={x}");
        assert!(y >= work.1 + 12 && y + win.1 <= work.3 - 12, "y={y}");
        assert!(x + win.0 <= 1900, "应翻到光标左侧");
        assert!(y + win.1 <= 1020, "应翻到光标上方");

        // 2) 光标在左上角：完整落在工作区内并留出安全边距
        let (x, y) = place_popup_in_work_area((2, 2), work, win, 12);
        assert!(x >= work.0 + 12 && x + win.0 <= work.2 - 12);
        assert!(y >= work.1 + 12 && y + win.1 <= work.3 - 12);

        // 3) 左侧负坐标副屏：仍完整落在副屏工作区内
        let left_mon = (-1920, 0, 0, 1080);
        let (x, y) = place_popup_in_work_area((-10, 900), left_mon, win, 12);
        assert!(x >= left_mon.0 + 12 && x + win.0 <= left_mon.2 - 12, "x={x}");
        assert!(y >= left_mon.1 + 12 && y + win.1 <= left_mon.3 - 12, "y={y}");
    }

    #[test]
    fn tab_cycle_covers_all_six_tabs_both_directions() {
        let mut cur = Filter::All;
        let mut visited = vec![cur];
        for _ in 0..6 {
            cur = next_filter_tab(cur, true);
            visited.push(cur);
        }
        assert_eq!(
            visited,
            vec![
                Filter::All,
                Filter::Text,
                Filter::Image,
                Filter::Files,
                Filter::Pinned,
                Filter::Emoji,
                Filter::All
            ]
        );
        assert_eq!(next_filter_tab(Filter::All, false), Filter::Emoji);
        assert_eq!(next_filter_tab(Filter::Emoji, false), Filter::Pinned);
    }

    #[test]
    fn image_viewer_wheel_zoom_step_is_gentle() {
        // 标准 Windows 单格滚轮为 3 行（delta.y = 3.0）：单格缩放应为柔和的 ~7%，绝非 5 倍暴涨
        let f_up = wheel_notches_to_zoom(wheel_unit_to_notches(egui::MouseWheelUnit::Line, 3.0))
            .expect("应产生缩放系数");
        assert!((f_up - 1.07).abs() < 0.01, "单格放大应约 1.07，实际 {f_up}");

        let f_down = wheel_notches_to_zoom(wheel_unit_to_notches(egui::MouseWheelUnit::Line, -3.0))
            .expect("应产生缩小系数");
        assert!(
            (f_down - 1.0 / 1.07).abs() < 0.01,
            "单格缩小应约 0.935，实际 {f_down}"
        );
        assert_eq!(wheel_zoom_factor(&[]), None);
    }

    #[test]
    fn daily_shot_numbering_and_multi_select_fields_work() {
        let now = clippin_core::db::now_ts();
        let mk = |id: i64, ts: i64| ClipItem {
            id,
            kind: ItemKind::Image,
            preview: "图片 1920×1080".to_owned(),
            text: None,
            source_app: Some("Chrome.exe".to_owned()),
            size: 186_000,
            pinned: false,
            created_at: ts,
            blob_path: None,
        };
        let s1 = mk(10, now - 120);
        let s2 = mk(11, now - 60);
        let s3 = mk(12, now - 10);
        let prev_day = mk(5, now - 90_000);
        let map = compute_daily_shot_numbers(&[s3.clone(), s1.clone(), prev_day.clone(), s2.clone()]);
        assert_eq!(map.get(&10), Some(&1));
        assert_eq!(map.get(&11), Some(&2));
        assert_eq!(map.get(&12), Some(&3));
        assert_eq!(map.get(&5), Some(&1));

        let fields = vec!["daily_seq".to_owned(), "time".to_owned(), "dims".to_owned()];
        let (title, meta) = row_texts_with_fields(&s2, &fields, map.get(&11).copied());
        assert!(title.starts_with("截图2 · "), "title={title}");
        assert!(meta.contains("1,920×1,080"), "meta={meta}");
    }

    #[test]
    fn pop_in_easing_and_opacity_mapping_are_monotonic() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert!(ease_out_cubic(0.5) > 0.8, "三次缓出应快速起势、轻柔落稳");
        assert_eq!(theme::opacity_pct_to_alpha(100), 255);
        assert!(theme::opacity_pct_to_alpha(55) >= 140);
        assert!(theme::opacity_pct_to_alpha(75) < theme::opacity_pct_to_alpha(96));
    }
}
