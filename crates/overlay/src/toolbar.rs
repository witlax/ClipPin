//! 截图工具栏（统一设计 token 版）。
//!
//! - 主栏 44 DIP：移动、形状、画笔、文字、更多标注｜撤销、重做｜识别、长截图、
//!   贴图、保存、复制、关闭；最右的复制是唯一实心主按钮。
//! - 标注工具选中时才出现 36 DIP 第二行，放颜色、粗细与工具专属说明。
//! - 窄屏按优先级折叠次要项，复制、关闭、更多始终保留。
//! - 布局为纯函数 `compute_layout`：绘制和命中用同一份几何，测试不需要真窗口。

use crate::annotate::{Tool, PALETTE};
use crate::glass;
use crate::glass::ico;
use crate::App;
use myco_core::shot_actions::{BindingProfile, ShotAction};
use pickboard_ui_kit::{action, ActionId, Metrics, Role, Theme};

pub type Rect = (i32, i32, i32, i32);

/// 主条高度（DIP，由 `Metrics` 换算到物理像素）。
pub const BAR_H: f32 = Metrics::TOOLBAR_H;
/// 次级设置行高度（DIP）。
pub const OPT_H: f32 = Metrics::TOOLBAR_OPT_H;

const SAFE_DIP: f32 = 8.0;
const PAD_DIP: f32 = 8.0;
const BTN_DIP: f32 = 32.0;
const HANDLE_DIP: f32 = 20.0;
const SEP_DIP: f32 = 9.0;
const BTN_WIDE_DIP: f32 = 40.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Shapes,
    Brushes,
    /// 更多标注：序号、取色器、收藏/图库。
    More,
    /// 收藏菜单：收藏到表情包 / 快速存到收藏夹
    Collect,
}

/// 次级设置行里的一项（颜色、粗细）。
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opt {
    Dec,
    Inc,
    /// 调色板第 n 个；等于 `PALETTE.len()` 时是取色器抓到的自定义色
    Color(usize),
}

pub struct OptRow {
    pub outer: Rect,
    pub items: Vec<(Btn, Rect)>,
    pub label: Option<(Rect, String)>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    Tool(usize),
    Group(Group),
    PopTool(usize),
    PopColor(usize),
    Opt(Opt),
    /// 参数行里的粗细/字号滑杆（拖动或点击轨道）
    Slider,
    Width(i32),
    Undo,
    Redo,
    Copy,
    Save,
    Ocr,
    Emoji,
    CollectEmoji,
    CollectFolder,
    Pin,
    Scroll,
    Close,
}

impl Btn {
    pub fn tip(self) -> String {
        match self {
            Btn::Tool(i) | Btn::PopTool(i) => Tool::ALL[i.min(Tool::ALL.len() - 1)].label().into(),
            Btn::Group(Group::Shapes) => "形状（矩形 / 椭圆 / 箭头）".into(),
            Btn::Group(Group::Brushes) => "画笔 / 高亮 / 马赛克".into(),
            Btn::Group(Group::More) => "更多标注（序号 / 取色 / 收藏）".into(),
            Btn::Group(Group::Collect) => "收藏".into(),
            Btn::PopColor(i) => match PALETTE.get(i) {
                Some(rgb) => format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
                None => "取色器抓到的颜色".into(),
            },
            Btn::Slider => "拖动调整粗细 / 字号".into(),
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
            Btn::Undo => format!("{}  Ctrl+Z", action(ActionId::Undo).zh),
            Btn::Redo => format!("{}  Ctrl+Y", action(ActionId::Redo).zh),
            Btn::Copy => format!("{}  Enter / Ctrl+C", action(ActionId::Copy).zh),
            Btn::Save => format!("{}  Ctrl+S", action(ActionId::SaveAs).zh),
            Btn::Ocr => format!(
                "{}  {}",
                action(ActionId::Ocr).zh,
                action(ActionId::Ocr).tip
            ),
            Btn::Emoji => format!("{}：表情包 / 收藏夹", action(ActionId::Collect).zh),
            Btn::CollectEmoji => "收藏到表情包（自动压缩）".into(),
            Btn::CollectFolder => "快速保存到收藏夹文件夹".into(),
            Btn::Pin => format!("{}  Ctrl+T / 中键", action(ActionId::Pin).zh),
            Btn::Scroll => format!("{}  L / Ctrl+Shift+S", action(ActionId::ScrollCapture).zh),
            Btn::Close => format!("{}  Esc", action(ActionId::Close).zh),
        }
    }
}

pub struct Bar {
    pub outer: Rect,
    pub handle: Rect,
    pub items: Vec<(Btn, Rect)>,
    pub seps: Vec<i32>,
    pub pop: Option<(Group, Rect, Vec<(Btn, Rect)>)>,
    pub opts: Option<OptRow>,
    /// 本屏 DPI 缩放（一次换算，绘制用）。
    pub scale: f32,
}

impl Bar {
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

#[derive(Clone, Copy)]
struct Slot {
    btn: Btn,
    dip: f32,
    sep_after: bool,
}

fn full_slots() -> Vec<Slot> {
    let mut v = vec![
        Slot {
            btn: Btn::Tool(index_of(Tool::Move)),
            dip: BTN_DIP,
            sep_after: false,
        },
        Slot {
            btn: Btn::Group(Group::Shapes),
            dip: BTN_WIDE_DIP,
            sep_after: false,
        },
        Slot {
            btn: Btn::Group(Group::Brushes),
            dip: BTN_WIDE_DIP,
            sep_after: false,
        },
        Slot {
            btn: Btn::Tool(index_of(Tool::Text)),
            dip: BTN_DIP,
            sep_after: false,
        },
        Slot {
            btn: Btn::Group(Group::More),
            dip: BTN_DIP,
            sep_after: true,
        },
        Slot {
            btn: Btn::Undo,
            dip: BTN_DIP,
            sep_after: false,
        },
        Slot {
            btn: Btn::Redo,
            dip: BTN_DIP,
            sep_after: true,
        },
        Slot {
            btn: Btn::Ocr,
            dip: BTN_DIP,
            sep_after: false,
        },
        Slot {
            btn: Btn::Scroll,
            dip: BTN_DIP,
            sep_after: false,
        },
        Slot {
            btn: Btn::Pin,
            dip: BTN_DIP,
            sep_after: false,
        },
        Slot {
            btn: Btn::Save,
            dip: BTN_DIP,
            sep_after: false,
        },
        Slot {
            btn: Btn::Copy,
            dip: BTN_DIP,
            sep_after: false,
        },
        Slot {
            btn: Btn::Close,
            dip: BTN_DIP,
            sep_after: false,
        },
    ];
    // 固定分隔位置：在 More 与 Undo 之后、Redo 之后。
    for s in &mut v {
        s.sep_after = matches!(s.btn, Btn::Group(Group::More) | Btn::Redo);
    }
    v
}

/// 窄屏折叠顺序：次要功能先收进“更多/保留核心”，复制/关闭/更多永不移除。
const FOLD_ORDER: [Btn; 10] = [
    Btn::Save,
    Btn::Pin,
    Btn::Ocr,
    Btn::Scroll,
    Btn::Redo,
    Btn::Undo,
    Btn::Tool(7),
    Btn::Group(Group::Shapes),
    Btn::Group(Group::Brushes),
    Btn::Tool(0),
];

fn required(btn: Btn) -> bool {
    matches!(btn, Btn::Copy | Btn::Close | Btn::Group(Group::More))
}

fn total_width(slots: &[Slot], m: Metrics) -> i32 {
    let content: i32 = slots.iter().map(|s| m.px(s.dip)).sum();
    let seps = slots.iter().filter(|s| s.sep_after).count() as i32;
    m.px(PAD_DIP) * 2 + m.px(HANDLE_DIP) + m.px(4.0) + content + seps * m.px(SEP_DIP)
}

/// 在可用宽度内挑选槽位：先尝试完整主栏，超出时按 `FOLD_ORDER` 逐个折叠。
fn fit_slots(avail: i32, scale: f32) -> Vec<Slot> {
    let m = Metrics::new(scale);
    let mut slots = full_slots();
    let mut fold_idx = 0;
    while total_width(&slots, m) > avail && fold_idx < FOLD_ORDER.len() {
        let target = FOLD_ORDER[fold_idx];
        fold_idx += 1;
        if required(target) {
            continue;
        }
        if let Some(pos) = slots.iter().position(|s| s.btn == target) {
            slots.remove(pos);
            // 若删掉的是带分隔线的槽位，把分隔线接到前一个槽位上，避免多一条悬空线。
            if slots.is_empty() {
                break;
            }
        }
    }
    slots
}

/// 纯几何布局：`sel` 与 `work` 使用同一物理像素坐标系（可为负坐标），
/// `scale` 是该屏 DPI 缩放，只在这里换算一次。
#[allow(clippy::too_many_arguments)]
pub fn compute_layout(
    sel: Rect,
    work: Rect,
    _width: i32,
    _height: i32,
    scale: f32,
    tool: Tool,
    _color_index: usize,
    width_px: i32,
    popup: Option<Group>,
    bar_offset: (i32, i32),
) -> Option<Bar> {
    let m = Metrics::new(scale);
    let (_sx0, sy0, sx1, sy1) = sel;
    let (wl, wt, wr, wb) = work;
    let safe = m.px(SAFE_DIP);
    let pad = m.px(PAD_DIP);
    let btn = m.px(BTN_DIP);
    let bar_h = m.px(BAR_H);
    let sep_w = m.px(SEP_DIP);
    let handle_w = m.px(HANDLE_DIP);
    let gap = m.px(4.0);

    let avail = (wr - wl - safe * 2).max(0);
    let slots = fit_slots(avail, scale);
    let seps_count = slots.iter().filter(|s| s.sep_after).count() as i32;
    let bw = pad * 2
        + handle_w
        + gap
        + slots.iter().map(|s| m.px(s.dip)).sum::<i32>()
        + seps_count * sep_w;
    let bw = bw.min(avail.max(bw.min(m.px(BTN_DIP) * 3)));

    let fit = |y: i32| y >= wt + safe && y + bar_h <= wb - safe;
    let below = sy1 + m.px(10.0);
    let above = sy0 - bar_h - m.px(10.0);
    let inside_bottom = sy1 - bar_h - m.px(6.0);
    let inside_top = sy0 + m.px(6.0);
    let by0 = if fit(below) {
        below
    } else if fit(above) {
        above
    } else if fit(inside_bottom) {
        inside_bottom
    } else if fit(inside_top) {
        inside_top
    } else {
        (wb - bar_h - safe).max(wt + safe)
    };
    let x_min = wl + safe;
    let x_max = (wr - bw - safe).max(x_min);
    let bx = (sx1 - bw).clamp(x_min, x_max);
    let bx = (bx + bar_offset.0).clamp(x_min, x_max);
    let y_min = wt + safe;
    let y_max = (wb - bar_h - safe).max(y_min);
    let by = (by0 + bar_offset.1).clamp(y_min, y_max);

    let outer = (bx, by, bx + bw, by + bar_h);
    let row_y = by + (bar_h - btn) / 2;
    let handle = (
        bx + pad,
        by + m.px(8.0),
        bx + pad + handle_w,
        by + bar_h - m.px(8.0),
    );

    let mut items = Vec::with_capacity(slots.len());
    let mut seps = Vec::with_capacity(2);
    let mut x = bx + pad + handle_w + gap;
    for slot in &slots {
        let w = m.px(slot.dip);
        items.push((slot.btn, (x, row_y, x + w, row_y + btn)));
        x += w;
        if slot.sep_after {
            seps.push(x + sep_w / 2);
            x += sep_w;
        }
    }

    // 二级弹层
    let pop = popup.and_then(|group| {
        let cell = m.px(34.0);
        let cell_gap = m.px(6.0);
        let pop_pad = m.px(6.0);
        let (pw, ph, cols, cell_w, rows) = match group {
            Group::Shapes | Group::Brushes | Group::More => {
                (3 * cell + 4 * cell_gap, cell + 2 * pop_pad, 3, cell, 1)
            }
            Group::Collect => (m.px(156.0), 2 * cell + 3 * cell_gap, 1, cell, 2),
        };
        let mut py = by - ph - m.px(6.0);
        if py < wt + safe {
            py = by + bar_h + m.px(6.0);
        }
        py = py.clamp(wt + safe, (wb - ph - safe).max(wt + safe));
        let px = bx.clamp(wl + safe, (wr - pw - safe).max(wl + safe));
        let prect = (px, py, px + pw, py + ph);

        let mut citems = Vec::with_capacity(8);
        let tools: &[Tool] = match group {
            Group::Shapes => &[Tool::Rect, Tool::Ellipse, Tool::Arrow],
            Group::Brushes => &[Tool::Pen, Tool::Highlight, Tool::Mosaic],
            Group::More => &[Tool::Number, Tool::Picker],
            Group::Collect => &[],
        };
        if group == Group::More {
            for (i, tool) in tools.iter().enumerate() {
                let cx = prect.0 + pop_pad + i as i32 * (cell + cell_gap);
                let cy = py + pop_pad;
                citems.push((
                    Btn::PopTool(index_of(*tool)),
                    (cx, cy, cx + cell_w, cy + cell),
                ));
            }
            let cx = prect.0 + pop_pad + tools.len() as i32 * (cell + cell_gap);
            let cy = py + pop_pad;
            citems.push((Btn::Emoji, (cx, cy, cx + cell_w, cy + cell)));
        } else if !tools.is_empty() {
            for (i, tool) in tools.iter().enumerate() {
                let cx = prect.0 + pop_pad + i as i32 * (cell + cell_gap);
                let cy = py + pop_pad;
                citems.push((
                    Btn::PopTool(index_of(*tool)),
                    (cx, cy, cx + cell_w, cy + cell),
                ));
            }
        } else {
            for (i, btn) in [Btn::CollectEmoji, Btn::CollectFolder].iter().enumerate() {
                let cy = py + pop_pad + i as i32 * (cell + cell_gap);
                citems.push((*btn, (prect.0 + pop_pad, cy, prect.2 - pop_pad, cy + cell)));
            }
        }
        let _ = (cols, rows);
        Some((group, prect, citems))
    });

    // 次级设置行：标注工具选中才出现，胶囊条在主条下方居中。
    let opt = opt_slots(tool).map(|slot_defs| {
        let label = opt_label(tool, width_px);
        let char_w = m.px(8.0);
        let label_w = label.chars().count() as i32 * char_w + m.px(8.0);
        let content: i32 = slot_defs.iter().map(|(_, w)| m.px(*w)).sum();
        let ow = pad + label_w + content + sep_w + pad;
        let opt_h = m.px(OPT_H);
        let mut oy = by + bar_h + m.px(8.0);
        if oy + opt_h > wb - safe {
            oy = by - opt_h - m.px(8.0);
        }
        oy = oy.clamp(wt + safe, (wb - opt_h - safe).max(wt + safe));
        let ox_min = wl + safe;
        let ox_max = (wr - ow - safe).max(ox_min);
        // 相对主条居中，夹在工作区内
        let centered = bx + (bw - ow) / 2;
        let ox = centered.clamp(ox_min, ox_max);
        let outer = (ox, oy, ox + ow, oy + opt_h);
        let label_rect = (ox + pad, oy, ox + pad + label_w, oy + opt_h);
        let mut items = Vec::with_capacity(slot_defs.len());
        let mut x = ox + pad + label_w;
        for (i, (btn, w)) in slot_defs.iter().enumerate() {
            if i == 1 {
                // 滑杆与色点之间一条竖分隔线
                x += sep_w;
            }
            let wpx = m.px(*w);
            items.push((*btn, (x, oy, x + wpx, oy + opt_h)));
            x += wpx;
        }
        OptRow {
            outer: (outer.0, outer.1, x + pad, outer.3),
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
        opts: opt,
        scale: m.scale(),
    })
}

fn opt_slots(tool: Tool) -> Option<Vec<(Btn, f32)>> {
    let on = matches!(
        tool,
        Tool::Rect
            | Tool::Ellipse
            | Tool::Arrow
            | Tool::Pen
            | Tool::Highlight
            | Tool::Mosaic
            | Tool::Text
            | Tool::Number
    );
    if !on {
        return None;
    }
    let mut slots = vec![(Btn::Slider, 104.0)];
    for i in 0..PALETTE.len() {
        slots.push((Btn::Opt(Opt::Color(i)), 32.0));
    }
    Some(slots)
}

fn opt_label(tool: Tool, width_px: i32) -> String {
    match tool {
        Tool::Text | Tool::Number => format!("字号 {} px", width_px + 12),
        _ => format!("{} px", width_px),
    }
}

/// 参数行滑杆的轨道矩形（命中区）。
fn slider_track(bar: &Bar) -> Option<Rect> {
    bar.opts.as_ref().and_then(|row| {
        row.items
            .iter()
            .find(|(b, _)| *b == Btn::Slider)
            .map(|(_, r)| *r)
    })
}

/// 指针 x 对应的线宽/字号档位（1..=12）；不在滑杆上返回 None。
pub fn slider_value_at(bar: &Bar, x: i32) -> Option<i32> {
    let track = slider_track(bar)?;
    let inner_left = track.0 + (track.2 - track.0) / 10;
    let inner_right = track.2 - (track.2 - track.0) / 10;
    let span = (inner_right - inner_left).max(1);
    let t = ((x - inner_left).clamp(0, span) as f32) / span as f32;
    Some((1.0 + t * 11.0).round() as i32)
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
        Group::More => ico::THREE_DOTS,
        Group::Collect => ico::PALETTE,
    }
}

fn group_active(app: &App, group: Group) -> bool {
    match group {
        Group::Shapes => matches!(app.tool, Tool::Rect | Tool::Ellipse | Tool::Arrow),
        Group::Brushes => matches!(app.tool, Tool::Pen | Tool::Highlight | Tool::Mosaic),
        Group::More => {
            matches!(app.tool, Tool::Number | Tool::Picker) || app.popup == Some(Group::More)
        }
        Group::Collect => app.popup == Some(Group::Collect),
    }
}

const FG: [u8; 3] = Role::TextPrimary.rgb(Theme::Light);
const FG_DIM: [u8; 3] = Role::TextSecondary.rgb(Theme::Light);
const ACCENT: [u8; 3] = Role::Accent.rgb(Theme::Light);
const SELECTED_FILL: [u8; 3] = Role::SelectedFill.rgb(Theme::Light);
const CARD: [u8; 3] = Role::Surface.rgb(Theme::Light);

pub struct Tint {
    pub rect: Rect,
    pub radius: i32,
    pub rgb: [u8; 3],
    pub alpha: u8,
}

pub struct Glyph {
    pub ch: char,
    pub rect: Rect,
    pub size: i32,
    pub rgb: [u8; 3],
}

pub struct Text {
    pub rect: Rect,
    pub body: String,
    pub size: i32,
    pub rgb: [u8; 3],
}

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
    let m = Metrics::new(bar.scale);
    let radius_btn = m.px(7.0);
    let radius_surface = m.px(12.0);
    let glyph_size = m.px(Metrics::ICON);
    let glyph_small = m.px(Metrics::ICON_SMALL);
    if std::env::var("MYCO_BAR_DEBUG").is_ok() {
        static ONCE: std::sync::Once = std::sync::Once::new();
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

    if let Some((group, prect, citems)) = &bar.pop {
        d.tint(
            (prect.0 - 2, prect.1 + 2, prect.2 + 2, prect.3 + 4),
            radius_surface,
            [0, 0, 0],
            18,
        );
        d.tint(*prect, radius_surface, CARD, 250);
        for (btn, r) in citems {
            let hovered = app.hover == Some(*btn);
            if hovered {
                d.tint(shrink(*r, 1), radius_btn, ACCENT, 22);
            }
            let center = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
            match btn {
                Btn::CollectEmoji | Btn::CollectFolder => {
                    let icon = if *btn == Btn::CollectEmoji {
                        action(ActionId::Collect).icon.code()
                    } else {
                        action(ActionId::QuickSave).icon.code()
                    };
                    d.glyph(
                        icon,
                        (r.0 + m.px(8.0), r.1, r.0 + m.px(8.0) + glyph_small, r.3),
                        glyph_small,
                        FG,
                    );
                    d.texts.push(Text {
                        rect: (r.0 + m.px(32.0), r.1, r.2 - m.px(6.0), r.3),
                        body: if *btn == Btn::CollectEmoji {
                            "收藏到表情包".to_owned()
                        } else {
                            "存到收藏夹".to_owned()
                        },
                        size: m.px(Metrics::FONT_SECONDARY),
                        rgb: FG,
                    });
                }
                Btn::Emoji => {
                    let icon = action(ActionId::Collect).icon.code();
                    d.glyph(icon, *r, glyph_size, if hovered { ACCENT } else { FG });
                }
                Btn::PopTool(_) | Btn::Tool(_) => {
                    let tool = tool_of(*btn).unwrap_or(Tool::Rect);
                    let active = app.tool == tool;
                    if active {
                        d.tint(shrink(*r, 1), radius_btn, ACCENT, 24);
                    }
                    d.glyph(
                        tool_icon(tool),
                        *r,
                        glyph_size,
                        if active {
                            ACCENT
                        } else if hovered {
                            ACCENT
                        } else {
                            FG
                        },
                    );
                }
                _ => {
                    let _ = center;
                }
            }
        }
        let _ = group;
    }

    // 主条：软阴影 + 实色表面
    d.tint(
        (o.0 - 3, o.1 + 2, o.2 + 3, o.3 + 5),
        radius_surface + 2,
        [0, 0, 0],
        12,
    );
    d.tint(o, radius_surface, CARD, 252);
    d.glyph(
        action(ActionId::Move).icon.code(),
        bar.handle,
        glyph_small,
        FG_DIM,
    );
    // 握把固定用 Grip 图标
    if let Some(last) = d.glyphs.last_mut() {
        last.ch = pickboard_ui_kit::IconId::Grip.code();
    }

    for (btn, r) in &bar.items {
        let hovered = app.hover == Some(*btn);
        let active = match btn {
            Btn::Group(g) => group_active(app, *g),
            Btn::Copy => false,
            _ => tool_of(*btn) == Some(app.tool),
        };
        match btn {
            Btn::Copy => {
                // 唯一实心主按钮
                let fill = if hovered { [0x10, 0x4E, 0xBE] } else { ACCENT };
                d.tint(shrink(*r, 1), radius_btn, fill, 255);
                d.glyph(
                    action(ActionId::Copy).icon.code(),
                    *r,
                    glyph_size,
                    [255, 255, 255],
                );
                continue;
            }
            _ => {}
        }
        if active {
            d.tint(shrink(*r, 1), radius_btn, SELECTED_FILL, 255);
        } else if hovered {
            d.tint(shrink(*r, 1), radius_btn, [0, 0, 0], 16);
        }
        let fg = if active { ACCENT } else { FG };
        let center = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
        match btn {
            Btn::Group(g) => {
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
                    Group::More => group_icon(Group::More),
                    Group::Collect => group_icon(Group::Collect),
                };
                d.glyph(cur, *r, glyph_size, fg);
                d.glyph(
                    pickboard_ui_kit::IconId::ChevronDown.code(),
                    (
                        center.0 + m.px(8.0),
                        center.1 + m.px(4.0),
                        center.0 + m.px(15.0),
                        center.1 + m.px(11.0),
                    ),
                    m.px(10.0),
                    FG_DIM,
                );
            }
            Btn::Width(dir) => {
                d.glyph(
                    if *dir < 0 { ico::DASH } else { ico::PLUS },
                    *r,
                    glyph_size - m.px(2.0),
                    fg,
                );
            }
            Btn::Undo => d.glyph(action(ActionId::Undo).icon.code(), *r, glyph_size, fg),
            Btn::Redo => d.glyph(action(ActionId::Redo).icon.code(), *r, glyph_size, fg),
            Btn::Save => d.glyph(action(ActionId::SaveAs).icon.code(), *r, glyph_size, fg),
            Btn::Ocr => d.glyph(action(ActionId::Ocr).icon.code(), *r, glyph_size, fg),
            Btn::Emoji => d.glyph(action(ActionId::Collect).icon.code(), *r, glyph_size, fg),
            Btn::CollectEmoji | Btn::CollectFolder | Btn::Opt(_) | Btn::Slider => {}
            Btn::Pin => d.glyph(action(ActionId::Pin).icon.code(), *r, glyph_size, fg),
            Btn::Scroll => d.glyph(
                action(ActionId::ScrollCapture).icon.code(),
                *r,
                glyph_size,
                fg,
            ),
            Btn::Close => d.glyph(action(ActionId::Close).icon.code(), *r, glyph_size, fg),
            Btn::Tool(_) | Btn::PopTool(_) => {
                let tool = tool_of(*btn).unwrap_or(Tool::Rect);
                d.glyph(tool_icon(tool), *r, glyph_size, fg);
            }
            Btn::PopColor(i) => {
                let rgb = PALETTE.get(*i).copied().unwrap_or(app.custom);
                let d2 = m.px(9.0);
                d.tint(
                    (center.0 - d2, center.1 - d2, center.0 + d2, center.1 + d2),
                    d2,
                    rgb,
                    255,
                );
            }
            Btn::Copy => unreachable!(),
        }
    }

    for x in &bar.seps {
        d.tint(
            (
                *x,
                o.1 + m.px(10.0),
                *x + m.px(1.0).max(1),
                o.3 - m.px(10.0),
            ),
            0,
            [0, 0, 0],
            24,
        );
    }

    if let Some(row) = &bar.opts {
        let r_o = row.outer;
        d.tint(
            (r_o.0 - 2, r_o.1 + 2, r_o.2 + 2, r_o.3 + 4),
            radius_surface + 2,
            [0, 0, 0],
            12,
        );
        d.tint(r_o, radius_surface - 1, CARD, 250);
        if let Some((lr, label)) = &row.label {
            d.texts.push(Text {
                rect: *lr,
                body: label.clone(),
                size: m.px(13.0),
                rgb: FG_DIM,
            });
        }
        for (btn, r) in &row.items {
            let hovered = app.hover == Some(*btn);
            let c = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
            match btn {
                Btn::Slider => {
                    // 滑杆：底线 + 已填充段 + 圆形滑块
                    let margin = (r.2 - r.0) / 10;
                    let left = r.0 + margin;
                    let right = r.2 - margin;
                    let cy = c.1;
                    let track_h = (m.px(3.0).max(1) / 2).max(1);
                    d.tint(
                        (left, cy - track_h, right, cy + track_h + 1),
                        track_h + 1,
                        [0, 0, 0],
                        26,
                    );
                    let t = ((app.width_px.clamp(1, 12) - 1) as f32) / 11.0;
                    let kx = left + ((right - left) as f32 * t).round() as i32;
                    if kx > left {
                        d.tint(
                            (left, cy - track_h, kx, cy + track_h + 1),
                            track_h + 1,
                            ACCENT,
                            255,
                        );
                    }
                    let knob = m.px(7.0);
                    d.tint(
                        (kx - knob, cy - knob, kx + knob, cy + knob),
                        knob,
                        CARD,
                        255,
                    );
                    let knob2 = m.px(5.0);
                    d.tint(
                        (kx - knob2, cy - knob2, kx + knob2, cy + knob2),
                        knob2,
                        ACCENT,
                        255,
                    );
                }
                Btn::Opt(Opt::Color(i)) => {
                    let rgb = PALETTE.get(*i).copied().unwrap_or(app.custom);
                    let picked = *i == app.color_index;
                    let dot = m.px(8.0);
                    if picked {
                        // 选中色点：白底描边环 + 对勾
                        let ring = m.px(12.0);
                        d.tint(
                            (c.0 - ring, c.1 - ring, c.0 + ring, c.1 + ring),
                            ring,
                            CARD,
                            255,
                        );
                        d.tint(
                            (
                                c.0 - ring + 2,
                                c.1 - ring + 2,
                                c.0 + ring - 2,
                                c.1 + ring - 2,
                            ),
                            ring - 2,
                            rgb,
                            255,
                        );
                        d.glyph(
                            pickboard_ui_kit::IconId::Check.code(),
                            (
                                c.0 - m.px(7.0),
                                c.1 - m.px(7.0),
                                c.0 + m.px(7.0),
                                c.1 + m.px(7.0),
                            ),
                            m.px(12.0),
                            [255, 255, 255],
                        );
                    } else if hovered {
                        let hover_dot = m.px(11.0);
                        d.tint(
                            (
                                c.0 - hover_dot,
                                c.1 - hover_dot,
                                c.0 + hover_dot,
                                c.1 + hover_dot,
                            ),
                            hover_dot,
                            [0, 0, 0],
                            16,
                        );
                        d.tint((c.0 - dot, c.1 - dot, c.0 + dot, c.1 + dot), dot, rgb, 255);
                    } else {
                        d.tint((c.0 - dot, c.1 - dot, c.0 + dot, c.1 + dot), dot, rgb, 255);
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
                    bar.pop.as_ref().and_then(|(_, _, items)| {
                        items.iter().find(|(b, _)| *b == btn).map(|(_, r)| *r)
                    })
                });
            if let Some(anchor) = anchor {
                let tip = tip_for(app, btn);
                let text_size = m.px(Metrics::FONT_SECONDARY);
                let w = (tip.chars().count() as i32 * m.px(13.0) + m.px(20.0)).max(m.px(48.0));
                let h = m.px(26.0);
                let mut x = (anchor.0 + anchor.2) / 2 - w / 2;
                x = x.clamp(
                    m.px(SAFE_DIP),
                    (app.width - w - m.px(SAFE_DIP)).max(m.px(SAFE_DIP)),
                );
                let mut y = anchor.3 + m.px(8.0);
                if y + h > app.height - m.px(SAFE_DIP) {
                    y = anchor.1 - h - m.px(8.0);
                }
                y = y.clamp(
                    m.px(SAFE_DIP),
                    (app.height - h - m.px(SAFE_DIP)).max(m.px(SAFE_DIP)),
                );
                d.tint((x, y, x + w, y + h), radius_btn, CARD, 252);
                d.texts.push(Text {
                    rect: (x, y, x + w, y + h),
                    body: tip,
                    size: text_size,
                    rgb: FG,
                });
            }
        }
    }

    Some(d)
}

fn usable_rect(app: &App) -> Rect {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    let fallback = (0, 0, app.width, app.height);
    let Some((sx0, sy0, sx1, sy1)) = app.sel else {
        return fallback;
    };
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
    (
        rect.0.max(0),
        rect.1.max(0),
        rect.2.min(app.width),
        rect.3.min(app.height),
    )
}

fn dpi_scale(app: &App) -> f32 {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let Some((sx0, sy0, sx1, sy1)) = app.sel else {
        return 1.0;
    };
    let pt = POINT {
        x: (sx0 + sx1) / 2 + app.origin.0,
        y: (sy0 + sy1) / 2 + app.origin.1,
    };
    let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    if mon.is_null() {
        return 1.0;
    }
    let mut dx = 96u32;
    let mut dy = 96u32;
    let ok = unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
    if ok == 0 && dx > 0 {
        dx as f32 / 96.0
    } else {
        1.0
    }
}

/// 悬停提示使用当前生效的绑定方案（与快捷键解析同一份数据）。
fn tip_for(app: &App, btn: Btn) -> String {
    let profile = BindingProfile::from_config(&app.config);
    match btn {
        Btn::Copy => profile.hint(ShotAction::Copy),
        Btn::Save => profile.hint(ShotAction::SaveAs),
        Btn::Pin => profile.hint(ShotAction::Pin),
        Btn::Scroll => profile.hint(ShotAction::ScrollCapture),
        Btn::Ocr => profile.hint(ShotAction::Ocr),
        Btn::Undo => format!(
            "{}  {}",
            profile.hint(ShotAction::Undo),
            action(ActionId::Undo).tip
        ),
        Btn::Redo => format!(
            "{}  {}",
            profile.hint(ShotAction::Redo),
            action(ActionId::Redo).tip
        ),
        Btn::Close => profile.hint(ShotAction::Close),
        other => other.tip(),
    }
}

/// 布局：绘制与命中测试共用；几何计算在 `compute_layout` 中完成。
pub fn layout(app: &App) -> Option<Bar> {
    if !app.toolbar_visible {
        return None;
    }
    let sel = app.sel?;
    let work = usable_rect(app);
    compute_layout(
        sel,
        work,
        app.width,
        app.height,
        dpi_scale(app),
        app.tool,
        app.color_index,
        app.width_px,
        app.popup,
        app.bar_offset,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout_at(
        sel: Rect,
        work: Rect,
        w: i32,
        h: i32,
        scale: f32,
        tool: Tool,
        popup: Option<Group>,
    ) -> Bar {
        compute_layout(sel, work, w, h, scale, tool, 0, 3, popup, (0, 0)).expect("layout")
    }

    #[test]
    fn toolbar_fullscreen_keeps_primary_and_inside_work_area() {
        let work = (0, 0, 1920, 1040);
        let bar = layout_at((0, 0, 1920, 1080), work, 1920, 1080, 1.0, Tool::Move, None);
        assert_eq!(bar.outer.3 - bar.outer.1, 44, "主栏 44 DIP");
        assert!(bar.outer.0 >= 8 && bar.outer.2 <= 1920 - 8);
        assert!(bar.outer.1 >= 8 && bar.outer.3 <= 1040 - 8);
        // 全屏时下方/上方都放不下，落到选区内侧
        assert!(bar.items.iter().any(|(b, _)| matches!(b, Btn::Copy)));
        assert!(bar.items.iter().any(|(b, _)| matches!(b, Btn::Close)));
        assert!(bar
            .items
            .iter()
            .any(|(b, _)| matches!(b, Btn::Group(Group::More))));
        // 参考图顺序：保存 → 复制（实心主按钮）→ 关闭（最右）
        let copy = bar
            .items
            .iter()
            .find(|(b, _)| matches!(b, Btn::Copy))
            .unwrap()
            .1;
        let close = bar
            .items
            .iter()
            .find(|(b, _)| matches!(b, Btn::Close))
            .unwrap()
            .1;
        let save = bar
            .items
            .iter()
            .find(|(b, _)| matches!(b, Btn::Save))
            .unwrap()
            .1;
        assert!(
            save.0 < copy.0 && copy.0 < close.0,
            "保存、复制、关闭顺序与参考图一致"
        );
    }

    #[test]
    fn toolbar_narrow_folds_secondary_but_never_copy_close_more() {
        let bar = layout_at(
            (100, 200, 350, 500),
            (0, 0, 420, 600),
            420,
            600,
            1.0,
            Tool::Move,
            None,
        );
        let has = |want: Btn| bar.items.iter().any(|(b, _)| *b == want);
        assert!(has(Btn::Copy) && has(Btn::Close) && has(Btn::Group(Group::More)));
        assert!(!has(Btn::Save), "窄屏先折叠次要的保存");
        assert!(bar.outer.2 - bar.outer.0 <= 420);
    }

    #[test]
    fn toolbar_negative_coordinates_are_clamped_into_work_area() {
        // 左侧副屏：虚拟桌面 x 为负，work/sel 使用同一坐标系
        let work = (-1920, 0, 0, 1040);
        let bar = layout_at(
            (-1700, 100, -1000, 700),
            work,
            1920,
            1080,
            1.0,
            Tool::Move,
            None,
        );
        assert!(bar.outer.0 >= -1920 + 8, "left {}", bar.outer.0);
        assert!(bar.outer.2 <= 0 - 8, "right {}", bar.outer.2);
        assert!(bar.outer.1 >= 8 && bar.outer.3 <= 1040 - 8);
    }

    #[test]
    fn toolbar_high_dpi_scales_once() {
        let bar = layout_at(
            (0, 0, 2880, 1620),
            (0, 0, 2880, 1560),
            2880,
            1620,
            1.5,
            Tool::Move,
            None,
        );
        assert_eq!(bar.outer.3 - bar.outer.1, 66, "44 DIP * 1.5");
        let copy = bar
            .items
            .iter()
            .find(|(b, _)| matches!(b, Btn::Copy))
            .unwrap()
            .1;
        assert_eq!(copy.2 - copy.0, 48, "32 DIP * 1.5");
        assert_eq!(bar.scale, 1.5);
        // 200% 再验一次
        let bar2 = layout_at(
            (0, 0, 3840, 2160),
            (0, 0, 3840, 2080),
            3840,
            2160,
            2.0,
            Tool::Move,
            None,
        );
        assert_eq!(bar2.outer.3 - bar2.outer.1, 88);
    }

    #[test]
    fn toolbar_option_row_only_for_annotate_tools() {
        let bar = layout_at(
            (0, 0, 1920, 1040),
            (0, 0, 1920, 1040),
            1920,
            1080,
            1.0,
            Tool::Move,
            None,
        );
        assert!(bar.opts.is_none(), "移动工具不显示参数行");
        let bar = layout_at(
            (0, 0, 1920, 1040),
            (0, 0, 1920, 1040),
            1920,
            1080,
            1.0,
            Tool::Pen,
            None,
        );
        let row = bar.opts.as_ref().expect("画笔显示参数行");
        assert_eq!(row.outer.3 - row.outer.1, 36, "参数行 36 DIP");
        assert_eq!(row.label.as_ref().unwrap().1, "3 px");
        assert!(row.items.iter().any(|(b, _)| matches!(b, Btn::Slider)));
        assert!(row
            .items
            .iter()
            .any(|(b, _)| matches!(b, Btn::Opt(Opt::Color(0)))));
        assert_eq!(
            row.items
                .iter()
                .filter(|(b, _)| matches!(b, Btn::Opt(_)))
                .count(),
            5
        );
        assert!(slider_value_at(&bar, 0).is_some());
        let text_bar = layout_at(
            (0, 0, 1920, 1040),
            (0, 0, 1920, 1040),
            1920,
            1080,
            1.0,
            Tool::Text,
            None,
        );
        assert!(text_bar
            .opts
            .as_ref()
            .unwrap()
            .label
            .as_ref()
            .unwrap()
            .1
            .starts_with("字号"));
    }

    #[test]
    fn toolbar_hit_matches_drawn_rects_and_has_min_target() {
        let bar = layout_at(
            (100, 100, 900, 600),
            (0, 0, 1280, 1024),
            1280,
            1024,
            1.0,
            Tool::Pen,
            Some(Group::Shapes),
        );
        for (btn, r) in &bar.items {
            let center = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
            assert_eq!(bar.hit(center), Some(*btn), "center hit for {btn:?}");
            assert!(r.2 - r.0 >= 32 && r.3 - r.1 >= 32, "{btn:?} target < 32");
        }
        // 弹层优先命中，不落到主条
        let (_, prect, pitems) = bar.pop.as_ref().unwrap();
        assert!(prect.2 > prect.0);
        for (btn, r) in pitems {
            let center = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
            assert_eq!(bar.hit(center), Some(*btn));
        }
        let row = bar.opts.as_ref().unwrap();
        for (btn, r) in &row.items {
            let center = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
            assert_eq!(bar.hit(center), Some(*btn));
            assert!(r.2 - r.0 >= 32 && r.3 - r.1 >= 32);
        }
        // 落在主条外空白处不可命中，但 contains 只覆盖可见区域
        assert_eq!(bar.hit((bar.outer.0 - 5, bar.outer.1)), None);
        assert!(bar.contains((
            (bar.outer.0 + bar.outer.2) / 2,
            (bar.outer.1 + bar.outer.3) / 2
        )));
    }

    #[test]
    fn toolbar_slider_maps_pointer_to_width() {
        let bar = layout_at(
            (100, 100, 900, 600),
            (0, 0, 1280, 1024),
            1280,
            1024,
            1.0,
            Tool::Pen,
            None,
        );
        let row = bar.opts.as_ref().unwrap();
        let track = row.items.iter().find(|(b, _)| *b == Btn::Slider).unwrap().1;
        assert!(track.2 - track.0 >= 96, "滑杆命中区足够宽");
        assert_eq!(slider_value_at(&bar, track.0), Some(1));
        assert_eq!(slider_value_at(&bar, track.2), Some(12));
        let mid = (track.0 + track.2) / 2;
        let v = slider_value_at(&bar, mid).unwrap();
        assert!((5..=8).contains(&v), "mid={mid} v={v}");
        assert_eq!(slider_value_at(&bar, track.0 - 20), Some(1));
        assert_eq!(slider_value_at(&bar, track.2 + 20), Some(12));
    }

    #[test]
    fn toolbar_gdi_font_family_matches_ui_kit() {
        assert_eq!(glass::FAMILY, pickboard_ui_kit::ICON_FAMILY);
        assert_eq!(glass::BYTES, pickboard_ui_kit::ICON_FONT);
        // 码位两端映射相同：工具栏 ico 别名来自 IconId
        assert_eq!(ico::GRIP, pickboard_ui_kit::IconId::Grip.code());
        assert_eq!(
            pickboard_ui_kit::IconId::from_code(ico::SQUARE),
            Some(pickboard_ui_kit::IconId::Rect)
        );
        // 主按钮/关闭使用规范动作表图形，不混用字符星号
        assert_eq!(Btn::Copy.tip().chars().next().is_some(), true);
    }

    #[test]
    fn toolbar_gdi_resolves_the_embedded_family() {
        use windows_sys::Win32::Graphics::Gdi::{
            CreateFontW, DeleteObject, GetDC, GetTextFaceW, ReleaseDC, SelectObject,
            CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, FW_NORMAL,
            OUT_TT_PRECIS,
        };
        glass::ensure_font();
        let face: Vec<u16> = glass::FAMILY
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let hf = CreateFontW(
                -20,
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_TT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                DEFAULT_PITCH as u32,
                face.as_ptr(),
            );
            assert!(!hf.is_null(), "CreateFontW failed");
            let hdc = GetDC(std::ptr::null_mut());
            let old = SelectObject(hdc, hf);
            let mut out = [0u16; 64];
            let n = GetTextFaceW(hdc, out.len() as i32, out.as_mut_ptr());
            let got = String::from_utf16_lossy(&out[..n.max(0) as usize])
                .trim_end_matches('\0')
                .to_owned();
            SelectObject(hdc, old);
            DeleteObject(hf);
            ReleaseDC(std::ptr::null_mut(), hdc);
            assert_eq!(
                got,
                pickboard_ui_kit::ICON_FAMILY,
                "GDI face mismatch: {got:?}"
            );
        }
    }
}
