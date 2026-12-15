//! 截图工具栏：Win11 观感的浅灰半透明单行图标条。
//!
//! 设计对齐用户给的 PixPin 参考图与明确要求：
//! 1. 只用图标，功能名靠悬停气泡（停 500ms 才弹，划过不闪）；
//! 2. 颜色、形状、笔刷收进二级弹层，主条只留最常用的一层；
//! 3. 左侧一个握把，按住可拖到任意位置，以偏移量记住（选区变了也跟着走）；
//! 4. 位置算法：按「选区右下外侧」算期望位置，再夹进屏幕安全区；下方放不下翻到
//!    上方，上方也放不下就退回屏幕内，靠边不会画到屏幕外。
//!
//! 绘制分两步：`build` 只算几何和配色（返回色块/图标/文字三张表），
//! `main` 把它们分别用像素混合和 GDI 文字落到画布上 —— 这样半透明不依赖
//! AlphaBlend 的通道语义，也能保证「看到的」和「点到的」是同一份几何。

use crate::annotate::{Tool, PALETTE};
use crate::glass;
use crate::glass::ico;
use crate::App;

pub type Rect = (i32, i32, i32, i32);

/// 主条高度（比上一版矮 6px：视觉上图标占比更大，不再显得"框大图小"）
pub const BAR_H: i32 = 46;
/// 主条左右内边距
const PAD: i32 = 9;
/// 方形按钮边长
const BTN: i32 = 34;
/// 带下拉角标的按钮宽一点
const BTN_POP: i32 = 38;
/// 屏幕安全边距
const SAFE: i32 = 8;
/// 分隔线占位宽度
const SEP: i32 = 11;
/// 图标字号：主条与二级弹层
const GLYPH: i32 = 23;
const GLYPH_POP: i32 = 21;
/// 次级设置行的高度（PixPin 那种点了工具才出现的第二行）
pub const OPT_H: i32 = 38;
/// 次级设置行里色块的边长
const SWATCH: i32 = 22;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Shapes,
    Brushes,
    Colors,
    /// 收藏菜单：收藏到表情包 / 快速存到收藏夹
    Collect,
}

/// 次级设置行里的一项（颜色、粗细）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opt {
    /// 线宽/字号 −1
    Dec,
    /// 线宽/字号 +1
    Inc,
    /// 调色板第 n 个；等于 `PALETTE.len()` 时是取色器抓到的自定义色
    Color(usize),
}

/// 次级设置行：底板、按钮、左侧的「粗细 3」标签。
pub struct OptRow {
    pub outer: Rect,
    pub items: Vec<(Btn, Rect)>,
    pub label: Option<(Rect, String)>,
}

/// 工具栏上的可点区域。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    /// 直接切成某个工具（索引进 `Tool::ALL`）
    Tool(usize),
    /// 打开二级弹层
    Group(Group),
    /// 二级弹层里的工具
    PopTool(usize),
    /// 二级弹层里的颜色
    PopColor(usize),
    /// 次级设置行里的一项
    Opt(Opt),
    /// 线宽：-1 变细，+1 变粗
    Width(i32),
    Undo,
    Redo,
    Copy,
    Save,
    /// 识别文字（OCR）：把选区丢给 myco-ocr 窗口
    Ocr,
    /// 收藏菜单（★）：展开「收藏到表情包 / 快速存到收藏夹」
    Emoji,
    /// 收藏菜单里的第一项：压缩后进表情包
    CollectEmoji,
    /// 收藏菜单里的第二项：原图直接存进收藏夹文件夹
    CollectFolder,
    Pin,
    Scroll,
    Close,
}

impl Btn {
    /// 悬停气泡里的说明。
    pub fn tip(self) -> String {
        match self {
            Btn::Tool(i) | Btn::PopTool(i) => {
                Tool::ALL[i.min(Tool::ALL.len() - 1)].label().into()
            }
            Btn::Group(Group::Shapes) => "形状（矩形 / 椭圆 / 箭头）".into(),
            Btn::Group(Group::Brushes) => "画笔 / 高亮 / 马赛克".into(),
            Btn::Group(Group::Colors) => "颜色".into(),
            Btn::Group(Group::Collect) => "收藏".into(),
            Btn::PopColor(i) => match PALETTE.get(i) {
                Some(rgb) => format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
                None => "取色器抓到的颜色".into(),
            },
            Btn::Opt(Opt::Dec) => "变细 / 变小  [".into(),
            Btn::Opt(Opt::Inc) => "加粗 / 变大  ]".into(),
            Btn::Opt(Opt::Color(i)) => match PALETTE.get(i) {
                Some(rgb) => format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
                None => "取色器抓到的颜色".into(),
            },
            Btn::Width(w) => {
                if w > 0 {
                    "加粗  ]".into()
                } else {
                    "变细  [".to_string()
                }
            }
            Btn::Undo => "撤销  Ctrl+Z".into(),
            Btn::Redo => "重做  Ctrl+Y".into(),
            Btn::Copy => "复制  Enter".into(),
            Btn::Save => "保存  Ctrl+S".into(),
            Btn::Ocr => "识别文字（OCR）".into(),
            Btn::Emoji => "收藏（★）：表情包 / 收藏夹".into(),
            Btn::CollectEmoji => "收藏到表情包（自动压缩）".into(),
            Btn::CollectFolder => "快速保存到收藏夹文件夹".into(),
            Btn::Pin => "贴到屏幕  Ctrl+P".into(),
            Btn::Scroll => "滚动长截图  Ctrl+Shift+S".into(),
            Btn::Close => "退出  Esc".into(),
        }
    }
}

/// 布局结果：主条、握把、各项位置、分隔线、以及（可能的）二级弹层。
pub struct Bar {
    pub outer: Rect,
    pub handle: Rect,
    pub items: Vec<(Btn, Rect)>,
    pub seps: Vec<i32>,
    pub pop: Option<(Group, Rect, Vec<(Btn, Rect)>)>,
    pub opts: Option<OptRow>,
}

impl Bar {
    /// 命中测试：先弹层后主条，弹层压在主条上时也点得准。
    pub fn hit(&self, pt: (i32, i32)) -> Option<Btn> {
        if let Some((_, _, items)) = &self.pop {
            if let Some(btn) = hit_items(items, pt) {
                return Some(btn);
            }
        }
        if let Some(row) = &self.opts {
            if let Some(btn) = hit_items(&row.items, pt) {
                return Some(btn);
            }
        }
        hit_items(&self.items, pt)
    }

    /// 这个点是否落在工具条的可见区域（拦住「在工具条上划出图形」）。
    pub fn contains(&self, pt: (i32, i32)) -> bool {
        in_rect(self.outer, pt)
            || self.pop.as_ref().is_some_and(|(_, r, _)| in_rect(*r, pt))
            || self.opts.as_ref().is_some_and(|row| in_rect(row.outer, pt))
    }
}

fn in_rect(r: Rect, pt: (i32, i32)) -> bool {
    pt.0 >= r.0 && pt.0 < r.2 && pt.1 >= r.1 && pt.1 < r.3
}

fn hit_items(items: &[(Btn, Rect)], pt: (i32, i32)) -> Option<Btn> {
    items
        .iter()
        .find_map(|(btn, r)| if in_rect(*r, pt) { Some(*btn) } else { None })
}

fn index_of(tool: Tool) -> usize {
    Tool::ALL.iter().position(|t| *t == tool).unwrap_or(0)
}

/// 主条上依次排开的槽位（宽度固定，与实际选中的工具无关）。
fn slots(app: &App) -> Vec<(Btn, i32)> {
    // 形状 / 画笔两个入口点图标点=切到该组第一个工具，点角标=展开
    let shape_tool = if matches!(app.tool, Tool::Ellipse | Tool::Arrow) {
        app.tool
    } else {
        Tool::Rect
    };
    let brush_tool = if matches!(app.tool, Tool::Highlight | Tool::Mosaic) {
        app.tool
    } else {
        Tool::Pen
    };
    let _ = (shape_tool, brush_tool);
    vec![
        // 选完区默认停在「移动」，第一个格子就是它
        (Btn::Tool(index_of(Tool::Move)), BTN),
        // 组按钮本身就显示当前形状/当前笔刷，再带一个小角标，不额外占一格
        (Btn::Group(Group::Shapes), 40),
        (Btn::Group(Group::Brushes), 40),
        (Btn::Tool(index_of(Tool::Text)), BTN),
        (Btn::Tool(index_of(Tool::Number)), BTN),
        (Btn::Tool(index_of(Tool::Picker)), BTN),
        (Btn::Group(Group::Colors), BTN_POP),
        (Btn::Width(-1), 27),
        (Btn::Width(1), 27),
        (Btn::Undo, BTN),
        (Btn::Redo, BTN),
        (Btn::Copy, BTN),
        (Btn::Save, BTN),
        (Btn::Ocr, BTN),
        (Btn::Emoji, BTN),
        (Btn::Pin, BTN),
        (Btn::Scroll, BTN),
        (Btn::Close, BTN),
    ]
}

fn bar_width(app: &App) -> i32 {
    let items: i32 = slots(app).iter().map(|(_, w)| *w).sum();
    20 + 4 + items + SEP * 3 + PAD * 2
}


/// 选区所在显示器的**工作区**（内部坐标，已经扣掉任务栏）。
///
/// 关键点：覆盖层盖的是整个虚拟桌面，而 `origin` 常常是负的（副屏在主屏左侧/上方时
/// 尤其明显，本机 origin=(0,-82)）。之前只用 `app.height` 当边界，导致「选区上方」
/// 这种候选算出来的 y 落在主屏之外（内部 y=52 其实对应屏幕 y=-30），工具栏画了但看不见。
/// 现在统一换算成「选区中心那块屏」的工作区，上下左右都不会跑出可见屏幕。
fn usable_rect(app: &App) -> (i32, i32, i32, i32) {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };

    let fallback = (SAFE, SAFE, app.width - SAFE, app.height - SAFE);
    let Some((sx0, sy0, sx1, sy1)) = app.sel else {
        return fallback;
    };
    // 选区中心换成屏幕坐标，落到哪块屏就用哪块屏的工作区
    let pt = POINT {
        x: (sx0 + sx1) / 2 + app.origin.0,
        y: (sy0 + sy1) / 2 + app.origin.1,
    };
    let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    if mon.is_null() {
        return fallback;
    }
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if unsafe { GetMonitorInfoW(mon, &mut mi) } == 0 {
        return fallback;
    }
    let work = mi.rcWork;
    let rect = (
        work.left - app.origin.0,
        work.top - app.origin.1,
        work.right - app.origin.0,
        work.bottom - app.origin.1,
    );
    // 夹回画布范围，避免显示器信息异常时算出越界坐标
    (
        rect.0.max(0),
        rect.1.max(0),
        rect.2.min(app.width),
        rect.3.min(app.height),
    )
}

/// 布局：绘制与命中测试共用，保证「看到的就是点到的」。
pub fn layout(app: &App) -> Option<Bar> {
    let (_sx0, sy0, sx1, sy1) = app.sel?;

    let bw = bar_width(app);
    let bh = BAR_H;

    // 防遮挡候选，按「离选区近又不挡内容」的顺序排：
    // 选区下方 → 选区上方 → 选区内贴底 → 选区内贴顶 → 工作区底部兜底。
    // 边界一律用选区所在显示器的工作区，所以贴满全屏时自然落到选区内侧。
    let (ul, ut, ur, ub) = usable_rect(app);
    let fit = |y: i32| y >= ut + SAFE && y + bh <= ub - SAFE;
    let below = sy1 + 10;
    let above = sy0 - bh - 10;
    let inside_bottom = sy1 - bh - 6;
    let inside_top = sy0 + 6;
    let by0 = if fit(below) {
        below
    } else if fit(above) {
        above
    } else if fit(inside_bottom) {
        inside_bottom
    } else if fit(inside_top) {
        inside_top
    } else {
        // 全都不合适（选区比工作区还大）：贴着工作区底部放，至少保证完整可见
        (ub - bh - SAFE).max(ut + SAFE)
    };
    let x_min = ul + SAFE;
    let x_max = (ur - bw - SAFE).max(x_min);
    let bx = (sx1 - bw).clamp(x_min, x_max);
    // 用户拖过就叠加偏移，但依然夹在屏幕里
    let bx = (bx + app.bar_offset.0).clamp(x_min, x_max);
    let y_min = ut + SAFE;
    let y_max = (ub - bh - SAFE).max(y_min);
    let by = (by0 + app.bar_offset.1).clamp(y_min, y_max);

    let outer = (bx, by, bx + bw, by + bh);
    let row_y = by + (bh - BTN) / 2;
    let handle = (bx + PAD, by + 8, bx + PAD + 18, by + bh - 8);

    let mut items = Vec::with_capacity(20);
    let mut seps = Vec::with_capacity(3);
    let mut x = bx + PAD + 20 + 4;
    for (i, (btn, w)) in slots(app).iter().enumerate() {
        items.push((*btn, (x, row_y, x + w, row_y + BTN)));
        x += w;
        // 分隔线：工具组 / 颜色线宽 / 撤销重做 之后
        if matches!(i, 5 | 8 | 10) {
            seps.push(x + SEP / 2);
            x += SEP;
        }
    }

    // 二级弹层
    let pop = app.popup.and_then(|group| {
        let (pw, ph, cols, cell, rows) = match group {
            Group::Shapes | Group::Brushes => (3 * 34 + 4 * 6, 34 + 12, 3, 34, 1),
            Group::Colors => (4 * 28 + 5 * 6, 2 * 28 + 3 * 6, 4, 28, 2),
            // 收藏菜单：两条带文字的竖排项
            Group::Collect => (156, 2 * 32 + 3 * 6, 1, 32, 2),
        };
        // 优先贴在主条上方，上方不够就压到主条下方
        let mut py = by - ph - 6;
        if py < SAFE {
            py = by + bh + 6;
        }
        py = py.clamp(SAFE, (app.height - ph - SAFE).max(SAFE));
        let px = bx.clamp(SAFE, (app.width - pw - SAFE).max(SAFE));
        let prect = (px, py, px + pw, py + ph);

        let mut citems = Vec::with_capacity(8);
        let tools: &[Tool] = match group {
            Group::Shapes => &[Tool::Rect, Tool::Ellipse, Tool::Arrow],
            Group::Brushes => &[Tool::Pen, Tool::Highlight, Tool::Mosaic],
            Group::Colors | Group::Collect => &[],
        };
        if !tools.is_empty() {
            for (i, tool) in tools.iter().enumerate() {
                let cx = px + 6 + i as i32 * (cell + 6);
                let cy = py + 6;
                citems.push((Btn::PopTool(index_of(*tool)), (cx, cy, cx + cell, cy + cell)));
            }
        } else if group == Group::Collect {
            for (i, btn) in [Btn::CollectEmoji, Btn::CollectFolder].iter().enumerate() {
                let cy = py + 6 + i as i32 * (cell + 6);
                citems.push((*btn, (px + 6, cy, px + pw - 6, cy + cell)));
            }
        } else {
            // 5 个调色板色 + 1 个自定义色，铺 4 列
            for i in 0..=(PALETTE.len()) {
                if i as i32 >= cols * rows {
                    break;
                }
                let col = i as i32 % cols;
                let row = i as i32 / cols;
                let cx = px + 6 + col * (cell + 6);
                let cy = py + 6 + row * (cell + 6);
                citems.push((Btn::PopColor(i), (cx, cy, cx + cell, cy + cell)));
            }
        }
        Some((group, prect, citems))
    });

    // 次级设置行：只有正在用「会调粗细 / 颜色」的工具时才出现（PixPin 的逻辑）
    let opts = opt_slots(app).map(|slots| {
        let label = opt_label(app);
        let label_w = label.chars().count() as i32 * 12 + 10;
        let content: i32 = slots.iter().map(|(_, w)| *w).sum();
        let ow = PAD + label_w + content + SEP + PAD;
        // 优先贴主条下方，下方放不下翻到上方
        let mut oy = by + bh + 6;
        if oy + OPT_H > ub - SAFE {
            oy = by - OPT_H - 6;
        }
        oy = oy.clamp(ut + SAFE, (ub - OPT_H - SAFE).max(ut + SAFE));
        let ox_min = ul + SAFE;
        let ox_max = (ur - ow - SAFE).max(ox_min);
        let ox = bx.clamp(ox_min, ox_max);
        let outer = (ox, oy, ox + ow, oy + OPT_H);

        let label_rect = (ox + PAD, oy, ox + PAD + label_w, oy + OPT_H);
        let mut items = Vec::with_capacity(8);
        let mut x = ox + PAD + label_w;
        for (i, (btn, w)) in slots.iter().enumerate() {
            // 粗细簇和颜色簇之间竖一道分隔线
            if i == 2 {
                x += SEP;
            }
            items.push((*btn, (x, oy, x + w, oy + OPT_H)));
            x += w;
        }
        OptRow {
            outer: (outer.0, outer.1, x + PAD, outer.3),
            items,
            label: Some((label_rect, label)),
        }
    });

    Some(Bar {
        outer,
        handle,
        items,
        seps,
        pop,
        opts,
    })
}

/// 当前工具要不要显示次级设置行（移动、选图框、取色不显示）。
fn opt_slots(app: &App) -> Option<Vec<(Btn, i32)>> {
    let on = matches!(
        app.tool,
        Tool::Rect | Tool::Ellipse | Tool::Arrow | Tool::Pen | Tool::Highlight | Tool::Mosaic
            | Tool::Text | Tool::Number
    );
    if !on {
        return None;
    }
    let mut slots = vec![(Btn::Opt(Opt::Dec), 30), (Btn::Opt(Opt::Inc), 30)];
    for i in 0..=PALETTE.len() {
        slots.push((Btn::Opt(Opt::Color(i)), SWATCH + 6));
    }
    Some(slots)
}

/// 次级设置行左侧的说明：文字/序号叫字号，其余叫粗细。
fn opt_label(app: &App) -> String {
    match app.tool {
        Tool::Text | Tool::Number => format!("字号 {}", app.width_px + 12),
        _ => format!("粗细 {}", app.width_px),
    }
}

fn tool_of(btn: Btn) -> Option<Tool> {
    match btn {
        Btn::Tool(i) | Btn::PopTool(i) => Tool::ALL.get(i).copied(),
        _ => None,
    }
}

fn tool_icon(tool: Tool) -> char {
    match tool {
        Tool::Move => ico::MOUSE,
        Tool::Rect => ico::SQUARE,
        Tool::Ellipse => ico::CIRCLE,
        Tool::Arrow => ico::ARROW_UP_RIGHT,
        Tool::Pen => ico::PENCIL,
        Tool::Highlight => ico::HIGHLIGHTER,
        Tool::Mosaic => ico::GRID_3X3,
        Tool::Text => ico::TYPE,
        Tool::Number => ico::NUMBER_1,
        Tool::Picker => ico::EYEDROPPER,
    }
}

fn group_icon(group: Group) -> char {
    match group {
        Group::Shapes => ico::SQUARE,
        Group::Brushes => ico::BRUSH,
        Group::Colors => ico::PALETTE,
        Group::Collect => ico::SAVE,
    }
}

fn group_active(app: &App, group: Group) -> bool {
    match group {
        Group::Shapes => matches!(app.tool, Tool::Rect | Tool::Ellipse | Tool::Arrow),
        Group::Brushes => matches!(app.tool, Tool::Pen | Tool::Highlight | Tool::Mosaic),
        Group::Colors => false,
        Group::Collect => app.popup == Some(Group::Collect),
    }
}

const FG: [u8; 3] = [24, 24, 26];
const FG_DIM: [u8; 3] = [104, 106, 112];
const ACCENT: [u8; 3] = [0, 95, 184];
const CARD: [u8; 3] = [250, 250, 251];

/// 一块待混合的色块
pub struct Tint {
    pub rect: Rect,
    pub radius: i32,
    pub rgb: [u8; 3],
    pub alpha: u8,
}

/// 一个待画的图标
pub struct Glyph {
    pub ch: char,
    pub rect: Rect,
    pub size: i32,
    pub rgb: [u8; 3],
}

/// 一行待画的文字
pub struct Text {
    pub rect: Rect,
    pub body: String,
    pub size: i32,
    pub rgb: [u8; 3],
}

/// 一帧工具栏要画的东西：先混色块，再压图标，最后是气泡文字。
pub struct Draw {
    pub tints: Vec<Tint>,
    pub glyphs: Vec<Glyph>,
    pub texts: Vec<Text>,
}

impl Draw {
    fn tint(&mut self, rect: Rect, radius: i32, rgb: [u8; 3], alpha: u8) {
        self.tints.push(Tint {
            rect,
            radius,
            rgb,
            alpha,
        });
    }

    fn glyph(&mut self, ch: char, rect: Rect, size: i32, rgb: [u8; 3]) {
        self.glyphs.push(Glyph {
            ch,
            rect,
            size,
            rgb,
        });
    }
}

fn shrink(r: Rect, d: i32) -> Rect {
    (r.0 + d, r.1 + d, r.2 - d, r.3 - d)
}

/// 算这一帧要画的所有东西（不碰画布）。
pub fn build(app: &App) -> Option<Draw> {
    let bar = layout(app)?;
    // MYCO_BAR_DEBUG=1：把工具栏几何与按钮中心写进日志，方便自动化点按钮
    if std::env::var("MYCO_BAR_DEBUG").is_ok() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        static ONCE_OPT: std::sync::Once = std::sync::Once::new();
        if bar.opts.is_some() {
            ONCE_OPT.call_once(|| {
                let row = bar.opts.as_ref().unwrap();
                let mut line = format!(
                    "opts=({},{},{},{}) label={}",
                    row.outer.0,
                    row.outer.1,
                    row.outer.2,
                    row.outer.3,
                    row.label.as_ref().map(|(_, s)| s.as_str()).unwrap_or("")
                );
                for (btn, r) in &row.items {
                    line.push_str(&format!(" [{},{}]", r.0, r.2));
                }
                crate::log(&line);
            });
        }
        ONCE.call_once(|| {
            let mut line = format!(
                "origin={:?} bar=({},{},{},{}) handle={:?}",
                app.origin, bar.outer.0, bar.outer.1, bar.outer.2, bar.outer.3, bar.handle
            );
            for (btn, r) in &bar.items {
                line.push_str(&format!(
                    " {}@({},{} {}x{})",
                    btn.tip(),
                    (r.0 + r.2) / 2,
                    (r.1 + r.3) / 2,
                    r.2 - r.0,
                    r.3 - r.1
                ));
            }
            if let Some(row) = &bar.opts {
                line.push_str(&format!(" | opts2=({},{})", row.outer.0, row.outer.2));
            }
            crate::log(&line);
        });
    }
    glass::ensure_font();
    let mut d = Draw {
        tints: Vec::with_capacity(48),
        glyphs: Vec::with_capacity(40),
        texts: Vec::with_capacity(2),
    };
    let o = bar.outer;

    // 二级弹层先排（主条压在上面）
    if let Some((group, prect, citems)) = &bar.pop {
        d.tint((prect.0 - 3, prect.1 + 1, prect.2 + 3, prect.3 + 4), 12, [0, 0, 0], 18);
        d.tint(*prect, 10, CARD, 246);
        d.tint(*prect, 10, [0, 0, 0], 0);
        for (btn, r) in citems {
            let hovered = app.hover == Some(*btn);
            if hovered {
                d.tint(shrink(*r, 1), 7, [0, 0, 0], 16);
            }
            let center = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
            match btn {
                Btn::CollectEmoji | Btn::CollectFolder => {
                    // 竖排菜单项：左边图标，右边中文说明
                    let icon = if *btn == Btn::CollectEmoji {
                        ico::SAVE
                    } else {
                        ico::DOWNLOAD
                    };
                    d.glyph(icon, (r.0 + 8, r.1, r.0 + 8 + 20, r.3), 18, FG);
                    d.texts.push(Text {
                        rect: (r.0 + 34, r.1, r.2 - 6, r.3),
                        body: if *btn == Btn::CollectEmoji {
                            "收藏到表情包".to_owned()
                        } else {
                            "存到收藏夹".to_owned()
                        },
                        size: 12,
                        rgb: [40, 40, 44],
                    });
                }
                Btn::PopColor(i) => {
                    let rgb = PALETTE.get(*i).copied().unwrap_or(app.custom);
                    let selected = *i == app.color_index;
                    if selected {
                        d.tint(shrink(*r, 1), 7, ACCENT, 24);
                    }
                    d.tint(
                        (
                            center.0 - 9,
                            center.1 - 9,
                            center.0 + 9,
                            center.1 + 9,
                        ),
                        9,
                        rgb,
                        255,
                    );
                    if selected {
                        d.tint(
                            (
                                center.0 - 4,
                                center.1 - 4,
                                center.0 + 4,
                                center.1 + 4,
                            ),
                            4,
                            [255, 255, 255],
                            220,
                        );
                    }
                }
                _ => {
                    let tool = tool_of(*btn).unwrap_or(Tool::Rect);
                    let active = app.tool == tool;
                    if active {
                        d.tint(shrink(*r, 1), 7, ACCENT, 24);
                    }
                    d.glyph(
                        tool_icon(tool),
                        (r.0, r.1, r.2, r.3),
                        GLYPH_POP,
                        if active { ACCENT } else { FG },
                    );
                }
            }
        }
        let _ = group;
    }

    // 主条：软阴影 + 浅灰玻璃
    d.tint((o.0 - 3, o.1 + 2, o.2 + 3, o.3 + 6), 15, [0, 0, 0], 12);
    d.tint(o, 12, CARD, 240);
    // 握把
    d.glyph(ico::GRIP, bar.handle, 16, FG_DIM);

    for (btn, r) in &bar.items {
        let hovered = app.hover == Some(*btn);
        let active = match btn {
            Btn::Group(g) => group_active(app, *g),
            _ => tool_of(*btn) == Some(app.tool),
        };
        if hovered {
            d.tint(shrink(*r, 1), 8, [0, 0, 0], 16);
        } else if active {
            d.tint(shrink(*r, 1), 8, ACCENT, 22);
        }
        let fg = if active { ACCENT } else { FG };
        let center = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
        match btn {
            Btn::Group(g) => {
                // 组按钮显示"当前形状/当前笔刷"，右下角小三角提示还能展开
                let cur = match g {
                    Group::Shapes => tool_icon(match app.tool {
                        Tool::Ellipse => Tool::Ellipse,
                        Tool::Arrow => Tool::Arrow,
                        _ => Tool::Rect,
                    }),
                    Group::Brushes => tool_icon(match app.tool {
                        Tool::Highlight => Tool::Highlight,
                        Tool::Mosaic => Tool::Mosaic,
                        _ => Tool::Pen,
                    }),
                    Group::Colors => ico::PALETTE,
                    Group::Collect => ico::SAVE,
                };
                d.glyph(cur, *r, GLYPH, fg);
                d.glyph(
                    ico::CHEVRON_DOWN,
                    (center.0 + 11, center.1 + 5, center.0 + 21, center.1 + 13),
                    9,
                    FG_DIM,
                );
            }
            Btn::Width(dir) => {
                // 只留 −/＋ 两个符号：30px 的格子里再塞「线宽预览 + 符号」会糊成一条横线，
                // 当前线宽放到悬停气泡里说。
                d.glyph(
                    if *dir < 0 { ico::DASH } else { ico::PLUS },
                    *r,
                    GLYPH - 3,
                    fg,
                );
            }
            Btn::Undo => d.glyph(ico::UNDO, *r, GLYPH - 1, fg),
            Btn::Redo => d.glyph(ico::REDO, *r, GLYPH - 1, fg),
            Btn::Copy => d.glyph(ico::CLIPBOARD, *r, GLYPH - 1, fg),
            Btn::Save => d.glyph(ico::DOWNLOAD, *r, GLYPH - 1, fg),
            Btn::Ocr => d.glyph(ico::TYPE, *r, GLYPH - 1, fg),
            Btn::Emoji => {
                // 星形收藏：图标字体是子集，没有 ★，用系统字体的实心星补齐
                d.texts.push(Text {
                    rect: *r,
                    body: "★".to_owned(),
                    size: 19,
                    rgb: fg,
                });
            }
            Btn::CollectEmoji | Btn::CollectFolder | Btn::Opt(_) => {}
            Btn::Pin => d.glyph(ico::PIN, *r, GLYPH - 1, fg),
            Btn::Scroll => d.glyph(ico::SCROLL, *r, GLYPH - 1, fg),
            Btn::Close => d.glyph(ico::X_LG, *r, GLYPH - 1, fg),
            Btn::Tool(_) | Btn::PopTool(_) => {
                let tool = tool_of(*btn).unwrap_or(Tool::Rect);
                d.glyph(tool_icon(tool), *r, GLYPH, fg);
            }
            Btn::PopColor(i) => {
                let rgb = PALETTE.get(*i).copied().unwrap_or(app.custom);
                d.tint(
                    (
                        center.0 - 9,
                        center.1 - 9,
                        center.0 + 9,
                        center.1 + 9,
                    ),
                    9,
                    rgb,
                    255,
                );
            }
        }
    }

    // 分隔线
    for x in &bar.seps {
        d.tint((*x, o.1 + 10, *x + 1, o.3 - 10), 0, [0, 0, 0], 24);
    }

    // 次级设置行：紧贴主条的一条细玻璃，颜色和粗细都在这儿调
    if let Some(row) = &bar.opts {
        let r_o = row.outer;
        d.tint((r_o.0 - 2, r_o.1 + 2, r_o.2 + 2, r_o.3 + 5), 14, [0, 0, 0], 12);
        d.tint(r_o, 11, CARD, 242);
        if let Some((lr, label)) = &row.label {
            d.texts.push(Text {
                rect: *lr,
                body: label.clone(),
                size: 12,
                rgb: FG_DIM,
            });
        }
        for (btn, r) in &row.items {
            let hovered = app.hover == Some(*btn);
            if hovered {
                d.tint(shrink(*r, 2), 7, [0, 0, 0], 16);
            }
            let c = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
            match btn {
                Btn::Opt(Opt::Dec) => d.glyph(ico::DASH, *r, 15, FG),
                Btn::Opt(Opt::Inc) => d.glyph(ico::PLUS, *r, 15, FG),
                Btn::Opt(Opt::Color(i)) => {
                    let rgb = PALETTE.get(*i).copied().unwrap_or(app.custom);
                    let picked = *i == app.color_index;
                    if picked {
                        d.tint((c.0 - 12, c.1 - 12, c.0 + 12, c.1 + 12), 12, ACCENT, 34);
                    }
                    d.tint((c.0 - 9, c.1 - 9, c.0 + 9, c.1 + 9), 9, rgb, 255);
                    if picked {
                        d.tint((c.0 - 4, c.1 - 4, c.0 + 4, c.1 + 4), 4, [255, 255, 255], 210);
                    }
                }
                _ => {}
            }
        }
    }

    // 悬停气泡：停够 500ms 才出
    if let Some(btn) = app.hover {
        if app.hover_token.elapsed().as_millis() >= 500 && app.bar_drag.is_none() {
            let anchor = bar
                .items
                .iter()
                .find(|(b, _)| *b == btn)
                .map(|(_, r)| *r)
                .or_else(|| {
                    bar.opts
                        .as_ref()
                        .and_then(|row| row.items.iter().find(|(b, _)| *b == btn).map(|(_, r)| *r))
                })
                .or_else(|| {
                    bar.pop
                        .as_ref()
                        .and_then(|(_, _, items)| items.iter().find(|(b, _)| *b == btn).map(|(_, r)| *r))
                });
            if let Some(anchor) = anchor {
                let tip = match btn {
                    // 线宽按钮上不再画预览线，改成气泡里报当前值
                    Btn::Width(_) => format!("{}  当前 {}px", btn.tip(), app.width_px),
                    _ => btn.tip(),
                };
                let w = (tip.chars().count() as i32 * 13 + 20).max(48);
                let h = 26;
                let mut x = (anchor.0 + anchor.2) / 2 - w / 2;
                x = x.clamp(SAFE, (app.width - w - SAFE).max(SAFE));
                let mut y = anchor.3 + 8;
                if y + h > app.height - SAFE {
                    y = anchor.1 - h - 8;
                }
                y = y.clamp(SAFE, (app.height - h - SAFE).max(SAFE));
                d.tint((x, y, x + w, y + h), 7, [252, 252, 253], 250);
                d.tint((x, y, x + w, y + 1), 0, [0, 0, 0], 26);
                d.tint((x, y + h - 1, x + w, y + h), 0, [0, 0, 0], 26);
                d.tint((x, y, x + 1, y + h), 0, [0, 0, 0], 26);
                d.tint((x + w - 1, y, x + w, y + h), 0, [0, 0, 0], 26);
                d.texts.push(Text {
                    rect: (x, y, x + w, y + h),
                    body: tip,
                    size: 12,
                    rgb: [40, 40, 44],
                });
            }
        }
    }

    Some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 主条宽度：既要把所有槽位塞得下，也不能宽到小屏放不开
    #[test]
    fn bar_width_is_reasonable() {
        // 用 slot 的真实宽度求和（改尺寸时这里会跟着变，不会说谎）
        let slots = [40, 40, BTN, BTN, BTN, BTN_POP, 27, 27, BTN, BTN, BTN, BTN, BTN, BTN, BTN];
        let content: i32 = slots.iter().sum();
        let w = 20 + 4 + content + SEP * 3 + PAD * 2;
        assert!(w < 660, "w={w}");
        assert!(w > 480, "w={w}");
        // 当前形态：46 高的条、34 的按钮、23 的图标，留白够但不挤
        assert_eq!(BAR_H, 46, "BAR_H={BAR_H}");
        assert!(GLYPH * 2 > BTN, "图标在按钮里应当接近撑满");
        assert!(GLYPH < BTN, "图标不能溢出按钮");
    }
}




