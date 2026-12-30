//! 截图工具栏（统一设计 token 版）。
//!
//! - 主栏 44 DIP：移动、形状、画笔、文字、更多标注｜撤销、重做｜识别、长截图、
//!   贴图、保存、复制、关闭；最右的复制是唯一实心主按钮（参考图实心蓝底）。
//! - 主栏无拖动握把：整条按 32 DIP 方形命中区排布，分组之间用细竖线。
//! - 标注工具选中时才出现居中 36 DIP 参数胶囊：`3 px` + 滑杆 + 5 个色点。
//! - 窄屏按优先级折叠次要项，复制、关闭、更多始终保留。
//! - 布局为纯函数 `compute_layout`：绘制和命中用同一份几何，测试不需要真窗口。

use crate::annotate::{ArrowStyle, LineStyle, Tool, EXTENDED_PALETTE, PALETTE};
use crate::color_picker::{GraphicDraw, GraphicKind};
use crate::glass;
use crate::glass::ico;
use crate::App;
use clippin_core::i18n::{is_en, tr};
use clippin_core::shot_actions::{BindingProfile, ShotAction};
use clippin_ui_kit::{action, ActionId, Metrics, Role, Theme};

pub type Rect = (i32, i32, i32, i32);

/// 主条高度（DIP，由 `Metrics` 换算到物理像素）。
pub const BAR_H: f32 = Metrics::TOOLBAR_H;
/// 次级设置行高度（DIP）。
pub const OPT_H: f32 = Metrics::TOOLBAR_OPT_H;

const SAFE_DIP: f32 = 8.0;
const PAD_DIP: f32 = 14.0;
const BTN_DIP: f32 = 32.0;
const GAP_DIP: f32 = 2.0;
const SEP_DIP: f32 = 9.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// 形状组：矩形 / 椭圆 / 聚光灯
    Shapes,
    /// 画笔组：画笔 / 荧光高亮
    Brushes,
    /// 马赛克组：像素马赛克 / 平滑模糊
    Mosaic,
    /// 更多功能：移动选区 / 取色器 / 表情贴纸 / 收藏到表情包 / 存到收藏夹
    More,
    /// 收藏菜单（兼容）
    #[allow(dead_code)]
    Collect,
    /// 表情贴纸选择：5×2 缩略图网格
    Sticker,
    /// 自定义 HSV 拾色器弹层（2D 色板 + 色相条 + 吸管 + HEX 输入 + 确认/取消）
    ColorPalette,
    /// 形状样式下拉（空心/圆角/实心图形预览）
    ShapeStyle,
    /// 箭头样式下拉（实心/折线/双向箭头图形预览）
    ArrowStyle,
    /// 线型下拉（实线/虚线/点线图形预览）
    LineStyle,
    /// 序号样式下拉（实心圆/空心圈图形预览）
    NumberStyle,
    /// 文字字体下拉（显示用户在设置中配置的常用系统字体列表）
    TextFont,
    /// 文字描边弹层（开关 + 描边大小滑块 + 6 色点，对齐 PixPin）
    TextOutline,
    /// 文本框弹层（开关 + 不透明度/圆角/内边距滑块 + 6 背景色点，对齐 PixPin）
    TextBox,
}

impl Group {
    pub fn is_opt_popup(self) -> bool {
        matches!(
            self,
            Group::ColorPalette
                | Group::ShapeStyle
                | Group::ArrowStyle
                | Group::LineStyle
                | Group::NumberStyle
                | Group::TextFont
                | Group::TextOutline
                | Group::TextBox
        )
    }
}

/// 文字描边与文本框 6 枚快捷色（对齐 PixPin 参考图）。
pub const TEXT_DECO_COLORS: [[u8; 3]; 6] = [
    [0x11, 0x18, 0x27],
    [0xD6, 0x47, 0x50],
    [0xEF, 0xA9, 0x3F],
    [0x27, 0x96, 0x6B],
    [0x15, 0x5B, 0xD7],
    [0xFF, 0xFF, 0xFF],
];

/// 次级设置行里的一项（颜色、粗细、图形下拉、文字样式、序号步进、直接输入数值）。
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opt {
    Dec,
    Inc,
    /// 可点击直接键入字号/线宽/强度的数值框
    ValueEdit,
    /// 调色板第 n 个；等于 `PALETTE.len()` 时是自定义色
    Color(usize),
    /// 彩虹边框当前色块：点击打开自定义 HSV 拾色器
    ColorPalette,
    /// 形状样式图形下拉触发按钮
    ShapeStyleDrop,
    /// 箭头样式图形下拉触发按钮
    ArrowStyleDrop,
    /// 线型图形下拉触发按钮
    LineStyleDrop,
    /// 序号样式图形下拉触发按钮
    NumberStyleDrop,
    /// 序号起始值手动减一 / 直接输入 / 加一（对齐 PixPin 手动设序号）
    NumberSeqDec,
    NumberSeqVal,
    NumberSeqInc,
    /// 矩形/椭圆下拉项：空心直角 / 空心圆角 / 实心直角 / 实心圆角
    ShapeHollow,
    ShapeHollowRound,
    ShapeFilled,
    ShapeFilledRound,
    /// 画笔/形状/箭头线型下拉项：实线 / 虚线 / 点线
    LineSolid,
    LineDashed,
    LineDotted,
    /// 箭头/纯直线 9 种样式下拉项
    ArrowKind(ArrowStyle),
    /// 文字字体下拉触发按钮
    TextFont,
    /// 文字加粗开关
    TextBold,
    /// 文字斜体开关
    TextItalic,
    /// 文字描边弹层触发按钮
    TextOutlineDrop,
    /// 文本框弹层触发按钮
    TextBoxDrop,
    /// 序号样式下拉项：实心 / 空心
    NumberSolid,
    NumberHollow,
    /// 马赛克工具：像素马赛克模式
    MosaicPixel,
    /// 马赛克工具：平滑高斯模糊模式
    MosaicBlur,
    /// 聚光灯：矩形高亮区域
    SpotRect,
    /// 聚光灯：椭圆高亮区域
    SpotEllipse,
}

pub struct OptRow {
    pub outer: Rect,
    pub items: Vec<(Btn, Rect)>,
    #[allow(dead_code)]
    pub label: Option<(Rect, String)>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    Tool(usize),
    Group(Group),
    PopTool(usize),
    PopColor(usize),
    /// 扩展 18 色调色板里的第 i 枚色块（兼容）
    PopExtColor(usize),
    /// 文字字体下拉框里的第 i 个字体
    PopFont(usize),
    /// 自定义 HSV 拾色器内部交互区
    PickerSv,
    PickerHue,
    PickerEyedropper,
    PickerFmt,
    PickerHex,
    PickerOk,
    PickerCancel,
    /// 文字描边弹层控件
    TextOutlineToggle,
    TextOutlineSlider,
    TextOutlineColor(usize),
    /// 文本框弹层控件
    TextBoxToggle,
    TextBoxOpacitySlider,
    TextBoxRadiusSlider,
    TextBoxPadSlider,
    TextBoxColor(usize),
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
    /// 表情贴纸里第 n 个缩略图（n 对应 img 缓存里的下标）。
    StickerPick(usize),
    StickerPrev,
    StickerNext,
    CollectEmoji,
    CollectFolder,
    Pin,
    Scroll,
    Close,
}

impl Btn {
    pub fn tip(self) -> String {
        let en = is_en();
        match self {
            Btn::Tool(i) | Btn::PopTool(i) => Tool::ALL[i.min(Tool::ALL.len() - 1)].label().into(),
            Btn::Group(Group::Shapes) => tr("形状（矩形 / 椭圆 / 聚光灯）", "Shapes (Rect / Ellipse / Spotlight)").into(),
            Btn::Group(Group::Brushes) => tr("画笔 / 荧光高亮", "Pen / Highlighter").into(),
            Btn::Group(Group::Mosaic) => tr("马赛克 / 平滑模糊", "Mosaic / Blur").into(),
            Btn::Group(Group::More) => tr("更多（取色 / 贴纸 / 收藏）", "More (Picker / Sticker / Favorites)").into(),
            Btn::Group(Group::Sticker) => tr("表情贴纸", "Stickers").into(),
            Btn::Group(Group::Collect) => tr("收藏", "Favorites").into(),
            Btn::Group(Group::ColorPalette) => tr("自定义选择颜色", "Pick Custom Color").into(),
            Btn::Group(Group::ShapeStyle) => tr("选择形状样式", "Shape Style").into(),
            Btn::Group(Group::ArrowStyle) => tr("选择箭头样式", "Arrow Style").into(),
            Btn::Group(Group::LineStyle) => tr("选择线条样式", "Line Style").into(),
            Btn::Group(Group::NumberStyle) => tr("选择序号样式", "Number Style").into(),
            Btn::Group(Group::TextFont) => tr("选择文字字体", "Font Family").into(),
            Btn::Group(Group::TextOutline) => tr("文字描边设置", "Text Outline").into(),
            Btn::Group(Group::TextBox) => tr("文本框设置", "Text Box").into(),
            Btn::PopFont(_) => tr("切换此字体", "Select font").into(),
            Btn::TextOutlineToggle => tr("开关文字描边", "Toggle text outline").into(),
            Btn::TextOutlineSlider => tr("拖动调整描边粗细（1~6）", "Drag to adjust outline width (1–6)").into(),
            Btn::TextOutlineColor(_) => tr("选择描边颜色", "Outline color").into(),
            Btn::TextBoxToggle => tr("开关文本框背景", "Toggle text box background").into(),
            Btn::TextBoxOpacitySlider => tr("拖动调整文本框不透明度（0~100%）", "Text box opacity (0–100%)").into(),
            Btn::TextBoxRadiusSlider => tr("拖动调整文本框圆角（0~20）", "Text box corner radius (0–20)").into(),
            Btn::TextBoxPadSlider => tr("拖动调整文本框内边距（2~24）", "Text box padding (2–24)").into(),
            Btn::TextBoxColor(_) => tr("选择文本框背景色", "Text box background color").into(),
            Btn::PopColor(i) => match PALETTE.get(i) {
                Some(rgb) => format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
                None => tr("取色器抓到的颜色", "Picked color").into(),
            },
            Btn::PopExtColor(i) => match EXTENDED_PALETTE.get(i) {
                Some(rgb) => format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
                None => tr("调色板颜色", "Palette color").into(),
            },
            Btn::PickerSv => tr("点击或拖动调整饱和度与亮度", "Click/drag for saturation & value").into(),
            Btn::PickerHue => tr("点击或拖动调整色相", "Click/drag for hue").into(),
            Btn::PickerEyedropper => tr("从屏幕吸取颜色", "Eyedropper from screen").into(),
            Btn::PickerFmt => tr("切换 Hex / RGB 色值显示", "Switch Hex / RGB").into(),
            Btn::PickerHex => tr("点击直接输入 #RRGGBB 色值并回车确认", "Click to type #RRGGBB and press Enter").into(),
            Btn::PickerOk => tr("确认使用当前颜色", "Apply color").into(),
            Btn::PickerCancel => tr("取消并恢复原颜色", "Cancel").into(),
            Btn::Slider => tr("拖动调整粗细 / 字号", "Drag to adjust size").into(),
            Btn::Opt(Opt::Dec) => tr("变细 / 变小  [", "Smaller  [").into(),
            Btn::Opt(Opt::Inc) => tr("加粗 / 变大  ]", "Larger  ]").into(),
            Btn::Opt(Opt::ValueEdit) => tr("点击直接输入具体字号 / 线宽数值", "Click to type size").into(),
            Btn::Opt(Opt::Color(i)) => match PALETTE.get(i) {
                Some(rgb) => format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
                None => tr("自定义颜色", "Custom color").into(),
            },
            Btn::Opt(Opt::ColorPalette) => tr("自定义调色板（HSV / Hex 选色）", "Color Picker (HSV / Hex)").into(),
            Btn::Opt(Opt::ShapeStyleDrop) => tr("形状样式下拉选框", "Shape Style").into(),
            Btn::Opt(Opt::ArrowStyleDrop) => tr("箭头样式下拉选框", "Arrow Style").into(),
            Btn::Opt(Opt::LineStyleDrop) => tr("线条样式下拉选框", "Line Style").into(),
            Btn::Opt(Opt::NumberStyleDrop) => tr("序号样式下拉选框", "Number Style").into(),
            Btn::Opt(Opt::ShapeHollow) => tr("空心直角", "Outline").into(),
            Btn::Opt(Opt::ShapeHollowRound) => tr("空心圆角", "Rounded Outline").into(),
            Btn::Opt(Opt::ShapeFilled) => tr("实心填充", "Filled").into(),
            Btn::Opt(Opt::ShapeFilledRound) => tr("实心圆角", "Rounded Filled").into(),
            Btn::Opt(Opt::LineSolid) => tr("实线", "Solid").into(),
            Btn::Opt(Opt::LineDashed) => tr("虚线", "Dashed").into(),
            Btn::Opt(Opt::LineDotted) => tr("点线", "Dotted").into(),
            Btn::Opt(Opt::ArrowKind(st)) => match st {
                ArrowStyle::PlainLine => tr("纯直线（不含箭头）", "Plain Line").into(),
                ArrowStyle::Solid => tr("实心单箭头", "Solid Arrow").into(),
                ArrowStyle::DoubleSolid => tr("实心双向箭头", "Double Solid Arrow").into(),
                ArrowStyle::Open => tr("折线单箭头", "Open Arrow").into(),
                ArrowStyle::DoubleOpen => tr("折线双向箭头", "Double Open Arrow").into(),
                ArrowStyle::HollowTaper => tr("空心锥形箭头", "Hollow Tapered Arrow").into(),
                ArrowStyle::SolidTaper => tr("实心锥形箭头", "Solid Tapered Arrow").into(),
                ArrowStyle::Dimension => tr("标尺线段", "Dimension Line").into(),
                ArrowStyle::DoubleDimension => tr("双向标尺箭头", "Double Dimension Arrow").into(),
            },
            Btn::Opt(Opt::NumberSeqDec) => tr("下一个序号减 1", "Decrease next number").into(),
            Btn::Opt(Opt::NumberSeqVal) => tr("点击直接设置下一个序号数值", "Click to set next number").into(),
            Btn::Opt(Opt::NumberSeqInc) => tr("下一个序号加 1", "Increase next number").into(),
            Btn::Opt(Opt::TextFont) => tr("点击展开常用字体下拉框（可在设置中自定义）", "Choose font (customize in Settings)").into(),
            Btn::Opt(Opt::TextBold) => tr("文字加粗", "Bold").into(),
            Btn::Opt(Opt::TextItalic) => tr("文字斜体", "Italic").into(),
            Btn::Opt(Opt::TextOutlineDrop) => tr("文字描边（大小与颜色）", "Text Outline").into(),
            Btn::Opt(Opt::TextBoxDrop) => tr("文本框背景（不透明度/圆角/内边距/颜色）", "Text Box Background").into(),
            Btn::Opt(Opt::NumberSolid) => tr("实心圆序号", "Filled Badge").into(),
            Btn::Opt(Opt::NumberHollow) => tr("空心圈序号", "Hollow Ring").into(),
            Btn::Opt(Opt::MosaicPixel) => tr("像素马赛克", "Pixel Mosaic").into(),
            Btn::Opt(Opt::MosaicBlur) => tr("平滑模糊", "Smooth Blur").into(),
            Btn::Opt(Opt::SpotRect) => tr("矩形聚光灯", "Rectangle Spotlight").into(),
            Btn::Opt(Opt::SpotEllipse) => tr("椭圆聚光灯", "Ellipse Spotlight").into(),
            Btn::Width(w) => {
                if w > 0 {
                    tr("加粗  ]", "Larger  ]").into()
                } else {
                    tr("变细  [", "Smaller  [").into()
                }
            }
            Btn::Undo => format!("{}  Ctrl+Z", action(ActionId::Undo).label(en)),
            Btn::Redo => format!("{}  Ctrl+Y", action(ActionId::Redo).label(en)),
            Btn::Copy => format!("{}  Enter / Ctrl+C", action(ActionId::Copy).label(en)),
            Btn::Save => format!("{}  Ctrl+S", action(ActionId::SaveAs).label(en)),
            Btn::Ocr => format!(
                "{}  {}",
                action(ActionId::Ocr).label(en),
                action(ActionId::Ocr).tooltip(en)
            ),
            Btn::Emoji => tr("收藏：表情包 / 收藏夹", "Favorites: Emoji / Folder").into(),
            Btn::StickerPick(i) => format!("{} #{i}", tr("贴纸", "Sticker")),
            Btn::StickerPrev => tr("上一页表情", "Previous page").into(),
            Btn::StickerNext => tr("下一页表情", "Next page").into(),
            Btn::CollectEmoji => tr("收藏到表情包（自动压缩）", "Save to Emoji Pack").into(),
            Btn::CollectFolder => tr("快速保存到收藏夹文件夹", "Save to Favorites Folder").into(),
            Btn::Pin => format!(
                "{}  {}",
                action(ActionId::Pin).label(en),
                tr("Ctrl+T / 中键", "Ctrl+T / Middle Click")
            ),
            Btn::Scroll => format!("{}  L / Ctrl+Shift+S", action(ActionId::ScrollCapture).label(en)),
            Btn::Close => format!("{}  Esc", action(ActionId::Close).label(en)),
        }
    }
}

pub type PopLayout = (Group, Rect, Vec<(Btn, Rect)>);

pub struct Bar {
    pub outer: Rect,
    pub items: Vec<(Btn, Rect)>,
    pub seps: Vec<i32>,
    pub pop: Option<PopLayout>,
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

const GROUP_DIP: f32 = 38.0;
const GRIP_DIP: f32 = 16.0;

/// PixPin 风格紧凑分组主栏：尊重用户在设置里拖拽调整后的顺序与显隐偏好。
fn full_slots(keys: &[String]) -> Vec<Slot> {
    let tool = |t: Tool| Btn::Tool(index_of(t));
    let mut out: Vec<Slot> = Vec::with_capacity(18);
    let mut push_unique = |btn: Btn, dip: f32| {
        if !out.iter().any(|s| s.btn == btn) {
            out.push(Slot {
                btn,
                dip,
                sep_after: false,
            });
        }
    };
    let mut has_more_item = false;
    for k in keys {
        match k.as_str() {
            "rect" | "ellipse" | "spotlight" => push_unique(Btn::Group(Group::Shapes), GROUP_DIP),
            "pen" | "highlight" => push_unique(Btn::Group(Group::Brushes), GROUP_DIP),
            "arrow" => push_unique(tool(Tool::Arrow), BTN_DIP),
            "text" => push_unique(tool(Tool::Text), BTN_DIP),
            "number" => push_unique(tool(Tool::Number), BTN_DIP),
            "mosaic" => push_unique(Btn::Group(Group::Mosaic), GROUP_DIP),
            "eraser" => push_unique(tool(Tool::Eraser), BTN_DIP),
            "undo" => push_unique(Btn::Undo, BTN_DIP),
            "redo" => push_unique(Btn::Redo, BTN_DIP),
            "scroll" => push_unique(Btn::Scroll, BTN_DIP),
            "ocr" => push_unique(Btn::Ocr, BTN_DIP),
            "pin" => push_unique(Btn::Pin, BTN_DIP),
            "save" => push_unique(Btn::Save, BTN_DIP),
            "close" => push_unique(Btn::Close, BTN_DIP),
            "copy" => push_unique(Btn::Copy, BTN_DIP),
            "move" | "picker" | "sticker" | "collect_emoji" | "collect_folder" => {
                has_more_item = true;
            }
            _ => {}
        }
    }
    // 核心兜底项：确保形状、关闭、复制、更多永远可达
    let _ = has_more_item;
    push_unique(Btn::Group(Group::Shapes), GROUP_DIP);
    push_unique(Btn::Close, BTN_DIP);
    push_unique(Btn::Copy, BTN_DIP);
    push_unique(Btn::Group(Group::More), BTN_DIP);
    // 在绘制区 / 历史区 / 动作区边界补细分隔线
    let section_of = |b: Btn| -> u8 {
        match b {
            Btn::Group(Group::Shapes | Group::Brushes | Group::Mosaic) | Btn::Tool(_) => 0,
            Btn::Undo | Btn::Redo => 1,
            _ => 2,
        }
    };
    for i in 0..out.len().saturating_sub(1) {
        if section_of(out[i].btn) != section_of(out[i + 1].btn) {
            out[i].sep_after = true;
        }
    }
    out
}

/// 窄屏折叠顺序：次要功能先收起；复制 / 关闭 / 更多 / 形状组永不移除。
const FOLD_ORDER: [Btn; 12] = [
    Btn::Pin,
    Btn::Save,
    Btn::Ocr,
    Btn::Scroll,
    Btn::Redo,
    Btn::Undo,
    Btn::Tool(12), // eraser
    Btn::Tool(8),  // number
    Btn::Group(Group::Mosaic),
    Btn::Tool(7),  // text
    Btn::Tool(3),  // arrow
    Btn::Group(Group::Brushes),
];

fn required(btn: Btn) -> bool {
    matches!(
        btn,
        Btn::Copy | Btn::Close | Btn::Group(Group::More) | Btn::Group(Group::Shapes)
    )
}

fn total_width(slots: &[Slot], m: Metrics) -> i32 {
    let content: i32 = slots.iter().map(|s| m.px(s.dip)).sum();
    let mut extra = 0;
    for (i, slot) in slots.iter().enumerate() {
        if i > 0 {
            let prev_sep = slots[i - 1].sep_after;
            extra += if prev_sep {
                m.px(SEP_DIP)
            } else {
                m.px(GAP_DIP)
            };
        }
        let _ = slot;
    }
    // 左侧留出握把宽度（GRIP_DIP）+ 内边距
    m.px(PAD_DIP) + m.px(GRIP_DIP) + content + extra + m.px(PAD_DIP)
}

/// 在可用宽度内挑选槽位：先尝试完整主栏，超出时按 `FOLD_ORDER` 逐个折叠。
fn fit_slots(avail: i32, scale: f32, keys: &[String]) -> Vec<Slot> {
    let m = Metrics::new(scale);
    let mut slots = full_slots(keys);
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
    keys: &[String],
    font_count: usize,
) -> Option<Bar> {
    let m = Metrics::new(scale);
    let (_sx0, sy0, sx1, sy1) = sel;
    let (wl, wt, wr, wb) = work;
    let safe = m.px(SAFE_DIP);
    let pad = m.px(PAD_DIP);
    let btn = m.px(BTN_DIP);
    let bar_h = m.px(BAR_H);
    let sep_w = m.px(SEP_DIP);
    let gap = m.px(GAP_DIP);

    let avail = (wr - wl - safe * 2).max(0);
    let slots = fit_slots(avail, scale, keys);
    let bw = total_width(&slots, m);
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

    let mut items = Vec::with_capacity(slots.len());
    let mut seps = Vec::with_capacity(2);
    let mut x = bx + pad + m.px(GRIP_DIP);
    for (i, slot) in slots.iter().enumerate() {
        if i > 0 {
            x += if slots[i - 1].sep_after { sep_w } else { gap };
        }
        let w = m.px(slot.dip);
        items.push((slot.btn, (x, row_y, x + w, row_y + btn)));
        x += w;
        if slot.sep_after {
            seps.push(x + sep_w / 2);
        }
    }

    // 次级设置行：无主栏弹层时（或打开次级栏自身下拉/拾色器时）显示，彻底杜绝残留/重叠。
    let opt = if popup.is_none_or(Group::is_opt_popup) {
        opt_slots(tool)
    } else {
        None
    }
    .map(|slot_defs| {
        let label = opt_label(tool, width_px);
        let group_of = |b: Btn| -> u8 {
            match b {
                Btn::Slider | Btn::Opt(Opt::Dec | Opt::Inc | Opt::ValueEdit) => 2,
                Btn::Opt(Opt::Color(_) | Opt::ColorPalette) => 3,
                _ => 1,
            }
        };
        let mut seps_count = 0;
        let mut prev_g = 0u8;
        for (b, _) in &slot_defs {
            let g = group_of(*b);
            if prev_g != 0 && g != prev_g {
                seps_count += 1;
            }
            prev_g = g;
        }
        let content: i32 = slot_defs.iter().map(|(_, w)| m.px(*w)).sum();
        let ow = pad + content + seps_count * sep_w + pad;
        let opt_h = m.px(OPT_H);
        let mut oy = by + bar_h + m.px(8.0);
        if oy + opt_h > wb - safe {
            oy = by - opt_h - m.px(8.0);
        }
        oy = oy.clamp(wt + safe, (wb - opt_h - safe).max(wt + safe));
        let ox_min = wl + safe;
        let ox_max = (wr - ow - safe).max(ox_min);
        let centered = bx + (bw - ow) / 2;
        let ox = centered.clamp(ox_min, ox_max);
        let outer = (ox, oy, ox + ow, oy + opt_h);
        let mut items = Vec::with_capacity(slot_defs.len());
        let mut x = ox + pad;
        let mut prev_group = 0u8;
        for (btn, w) in slot_defs {
            let group = group_of(btn);
            if prev_group != 0 && group != prev_group {
                x += sep_w;
            }
            prev_group = group;
            let wpx = m.px(w);
            items.push((btn, (x, oy, x + wpx, oy + opt_h)));
            x += wpx;
        }
        OptRow {
            outer: (ox, outer.1, x + pad, outer.3),
            items,
            label: Some(((ox, oy, ox, oy), label)),
        }
    });

    // 二级弹出菜单 / 图形下拉选框 / 自定义 HSV 拾色器
    let pop = popup.map(|group| {
        let row_h = m.px(32.0);
        let row_gap = m.px(2.0);
        let pop_pad = m.px(6.0);
        let menu_w = m.px(144.0);
        let find_opt_x = |target: Btn| -> i32 {
            opt.as_ref()
                .and_then(|row| row.items.iter().find(|(b, _)| *b == target).map(|(_, r)| r.0))
                .unwrap_or(bx)
        };
        let anchor_x = match group {
            Group::ColorPalette => find_opt_x(Btn::Opt(Opt::ColorPalette)) - m.px(40.0),
            Group::ShapeStyle => find_opt_x(Btn::Opt(Opt::ShapeStyleDrop)),
            Group::ArrowStyle => find_opt_x(Btn::Opt(Opt::ArrowStyleDrop)),
            Group::LineStyle => find_opt_x(Btn::Opt(Opt::LineStyleDrop)),
            Group::NumberStyle => find_opt_x(Btn::Opt(Opt::NumberStyleDrop)),
            Group::TextFont => find_opt_x(Btn::Opt(Opt::TextFont)),
            Group::TextOutline => find_opt_x(Btn::Opt(Opt::TextOutlineDrop)) - m.px(32.0),
            Group::TextBox => find_opt_x(Btn::Opt(Opt::TextBoxDrop)) - m.px(42.0),
            Group::Sticker => items
                .iter()
                .find(|(b, _)| *b == Btn::Group(Group::More))
                .map(|(_, r)| r.0)
                .unwrap_or(bx),
            g => items
                .iter()
                .find(|(b, _)| *b == Btn::Group(g))
                .map(|(_, r)| r.0)
                .unwrap_or(bx),
        };

        let (pw, ph, list_btns): (i32, i32, Vec<Btn>) = match group {
            Group::Shapes => {
                let btns = vec![
                    Btn::PopTool(index_of(Tool::Rect)),
                    Btn::PopTool(index_of(Tool::Ellipse)),
                    Btn::PopTool(index_of(Tool::Spotlight)),
                ];
                let h = pop_pad * 2 + btns.len() as i32 * row_h + (btns.len() as i32 - 1) * row_gap;
                (menu_w, h, btns)
            }
            Group::Brushes => {
                let btns = vec![
                    Btn::PopTool(index_of(Tool::Pen)),
                    Btn::PopTool(index_of(Tool::Highlight)),
                ];
                let h = pop_pad * 2 + btns.len() as i32 * row_h + (btns.len() as i32 - 1) * row_gap;
                (menu_w, h, btns)
            }
            Group::Mosaic => {
                let btns = vec![Btn::Opt(Opt::MosaicPixel), Btn::Opt(Opt::MosaicBlur)];
                let h = pop_pad * 2 + btns.len() as i32 * row_h + (btns.len() as i32 - 1) * row_gap;
                (menu_w, h, btns)
            }
            Group::More => {
                let btns = vec![
                    Btn::PopTool(index_of(Tool::Move)),
                    Btn::PopTool(index_of(Tool::Picker)),
                    Btn::PopTool(index_of(Tool::Sticker)),
                    Btn::CollectEmoji,
                    Btn::CollectFolder,
                ];
                let h = pop_pad * 2 + btns.len() as i32 * row_h + (btns.len() as i32 - 1) * row_gap;
                (menu_w, h, btns)
            }
            Group::Collect => {
                let btns = vec![Btn::CollectEmoji, Btn::CollectFolder];
                let h = pop_pad * 2 + btns.len() as i32 * row_h + (btns.len() as i32 - 1) * row_gap;
                (menu_w, h, btns)
            }
            Group::Sticker => {
                let c = m.px(40.0);
                let g = m.px(6.0);
                (5 * c + 6 * g, 2 * c + 3 * g + row_h, Vec::new())
            }
            Group::ShapeStyle => {
                let btns = if tool == Tool::Ellipse {
                    vec![Btn::Opt(Opt::ShapeHollow), Btn::Opt(Opt::ShapeFilled)]
                } else {
                    vec![
                        Btn::Opt(Opt::ShapeHollow),
                        Btn::Opt(Opt::ShapeHollowRound),
                        Btn::Opt(Opt::ShapeFilled),
                        Btn::Opt(Opt::ShapeFilledRound),
                    ]
                };
                let dr_h = m.px(30.0);
                let h = pop_pad * 2 + btns.len() as i32 * dr_h + (btns.len() as i32 - 1) * row_gap;
                (m.px(66.0), h, btns)
            }
            Group::ArrowStyle => {
                let btns: Vec<Btn> = ArrowStyle::ALL
                    .iter()
                    .copied()
                    .map(|s| Btn::Opt(Opt::ArrowKind(s)))
                    .collect();
                let dr_h = m.px(28.0);
                let h = pop_pad * 2 + btns.len() as i32 * dr_h + (btns.len() as i32 - 1) * row_gap;
                (m.px(88.0), h, btns)
            }
            Group::LineStyle => {
                let btns = vec![
                    Btn::Opt(Opt::LineSolid),
                    Btn::Opt(Opt::LineDashed),
                    Btn::Opt(Opt::LineDotted),
                ];
                let dr_h = m.px(30.0);
                let h = pop_pad * 2 + btns.len() as i32 * dr_h + (btns.len() as i32 - 1) * row_gap;
                (m.px(88.0), h, btns)
            }
            Group::NumberStyle => {
                let btns = vec![Btn::Opt(Opt::NumberSolid), Btn::Opt(Opt::NumberHollow)];
                let dr_h = m.px(30.0);
                let h = pop_pad * 2 + btns.len() as i32 * dr_h + (btns.len() as i32 - 1) * row_gap;
                (m.px(66.0), h, btns)
            }
            Group::TextFont => {
                let count = font_count.clamp(1, 14);
                let btns: Vec<Btn> = (0..count).map(Btn::PopFont).collect();
                let dr_h = m.px(28.0);
                let h = pop_pad * 2 + btns.len() as i32 * dr_h + (btns.len() as i32 - 1) * row_gap;
                (m.px(164.0), h, btns)
            }
            Group::TextOutline => (m.px(244.0), m.px(114.0), Vec::new()),
            Group::TextBox => (m.px(252.0), m.px(178.0), Vec::new()),
            Group::ColorPalette => (m.px(252.0), m.px(314.0), Vec::new()),
        };

        // 严禁弹层压到主栏或次级栏上：统一按「主栏+次级栏合围矩形」外侧避让（先下方，再上方，再左右侧）
        let bars_top = opt.as_ref().map_or(outer.1, |r| outer.1.min(r.outer.1));
        let bars_bot = opt.as_ref().map_or(outer.3, |r| outer.3.max(r.outer.3));
        let mut px = anchor_x.clamp(wl + safe, (wr - pw - safe).max(wl + safe));
        let py = if group.is_opt_popup() {
            let below_bars = bars_bot + m.px(6.0);
            let above_bars = bars_top - ph - m.px(6.0);
            if below_bars + ph <= wb - safe {
                below_bars
            } else if above_bars >= wt + safe {
                above_bars
            } else {
                // 纵向同时放不下两栏+弹层时，自动移到主/次栏右侧或左侧，彻底杜绝重叠
                let bars_right = opt.as_ref().map_or(outer.2, |r| outer.2.max(r.outer.2));
                let bars_left = opt.as_ref().map_or(outer.0, |r| outer.0.min(r.outer.0));
                if bars_right + m.px(8.0) + pw <= wr - safe {
                    px = bars_right + m.px(8.0);
                } else if bars_left - m.px(8.0) - pw >= wl + safe {
                    px = bars_left - m.px(8.0) - pw;
                }
                (wb - ph - safe).max(wt + safe)
            }
        } else {
            let above = by - ph - m.px(8.0);
            let below = by + bar_h + m.px(8.0);
            if above >= wt + safe {
                above
            } else {
                below.clamp(wt + safe, (wb - ph - safe).max(wt + safe))
            }
        };
        let prect = (px, py, px + pw, py + ph);

        let mut citems = Vec::with_capacity(14);
        if group == Group::Sticker {
            let c = m.px(40.0);
            let g = m.px(6.0);
            let top_y = py + pop_pad;
            let half = (prect.2 - prect.0 - 2 * pop_pad) / 2;
            citems.push((
                Btn::StickerPrev,
                (prect.0 + pop_pad, top_y, prect.0 + pop_pad + half, top_y + row_h),
            ));
            citems.push((
                Btn::StickerNext,
                (prect.2 - pop_pad - half, top_y, prect.2 - pop_pad, top_y + row_h),
            ));
            let grid_y = top_y + row_h + g;
            for r in 0..2 {
                for col in 0..5 {
                    let idx = (r * 5 + col) as usize;
                    let cx = prect.0 + g + col * (c + g);
                    let cy = grid_y + r * (c + g);
                    citems.push((Btn::StickerPick(idx), (cx, cy, cx + c, cy + c)));
                }
            }
        } else if group == Group::ColorPalette {
            // 复刻参考图「选择颜色」布局：顶部标题 + SV 正方形 + 吸管/色相条 + Hex/值 + 确认/取消
            let p = m.px(12.0);
            let title_h = m.px(28.0);
            // 右上角关闭
            citems.push((
                Btn::PickerCancel,
                (prect.2 - p - m.px(24.0), prect.1 + m.px(6.0), prect.2 - p, prect.1 + m.px(30.0)),
            ));
            // 2D SV 饱和度/亮度区
            let sv_y0 = prect.1 + title_h + m.px(4.0);
            let sv_h = m.px(164.0);
            citems.push((
                Btn::PickerSv,
                (prect.0 + p, sv_y0, prect.2 - p, sv_y0 + sv_h),
            ));
            // 中排：左侧吸管按钮 + 右侧水平色相彩虹滑轨
            let mid_y = sv_y0 + sv_h + m.px(10.0);
            let eye_w = m.px(30.0);
            let eye_h = m.px(28.0);
            citems.push((
                Btn::PickerEyedropper,
                (prect.0 + p, mid_y, prect.0 + p + eye_w, mid_y + eye_h),
            ));
            let hue_x0 = prect.0 + p + eye_w + m.px(10.0);
            let hue_y0 = mid_y + m.px(7.0);
            let hue_h = m.px(14.0);
            citems.push((
                Btn::PickerHue,
                (hue_x0, hue_y0, prect.2 - p, hue_y0 + hue_h),
            ));
            // 格式切换 + 可编辑 HEX/RGB 输入框
            let fmt_y = mid_y + eye_h + m.px(10.0);
            let fmt_h = m.px(28.0);
            let fmt_w = m.px(64.0);
            citems.push((
                Btn::PickerFmt,
                (prect.0 + p, fmt_y, prect.0 + p + fmt_w, fmt_y + fmt_h),
            ));
            citems.push((
                Btn::PickerHex,
                (prect.0 + p + fmt_w + m.px(8.0), fmt_y, prect.2 - p, fmt_y + fmt_h),
            ));
            // 底部右对齐：确认（主蓝按钮）+ 取消
            let foot_y = fmt_y + fmt_h + m.px(12.0);
            let foot_h = m.px(28.0);
            let btn_w = m.px(64.0);
            let cancel_x0 = prect.2 - p - btn_w;
            let ok_x0 = cancel_x0 - m.px(8.0) - btn_w;
            citems.push((Btn::PickerOk, (ok_x0, foot_y, ok_x0 + btn_w, foot_y + foot_h)));
            citems.push((
                Btn::PickerCancel,
                (cancel_x0, foot_y, cancel_x0 + btn_w, foot_y + foot_h),
            ));
        } else if group == Group::TextOutline {
            let p = m.px(12.0);
            let tog_h = m.px(24.0);
            citems.push((
                Btn::TextOutlineToggle,
                (prect.0 + p, prect.1 + m.px(10.0), prect.2 - p, prect.1 + m.px(10.0) + tog_h),
            ));
            let sl_y = prect.1 + m.px(42.0);
            let sl_h = m.px(24.0);
            citems.push((
                Btn::TextOutlineSlider,
                (prect.0 + m.px(68.0), sl_y, prect.2 - m.px(34.0), sl_y + sl_h),
            ));
            let cy0 = prect.1 + m.px(74.0);
            let dot_w = m.px(30.0);
            let dot_h = m.px(30.0);
            for i in 0..TEXT_DECO_COLORS.len() {
                let cx0 = prect.0 + p + i as i32 * (dot_w + m.px(6.0));
                citems.push((Btn::TextOutlineColor(i), (cx0, cy0, cx0 + dot_w, cy0 + dot_h)));
            }
        } else if group == Group::TextBox {
            let p = m.px(12.0);
            let tog_h = m.px(24.0);
            citems.push((
                Btn::TextBoxToggle,
                (prect.0 + p, prect.1 + m.px(10.0), prect.2 - p, prect.1 + m.px(10.0) + tog_h),
            ));
            let sl_x0 = prect.0 + m.px(68.0);
            let sl_x1 = prect.2 - m.px(36.0);
            let sl_h = m.px(24.0);
            citems.push((
                Btn::TextBoxOpacitySlider,
                (sl_x0, prect.1 + m.px(42.0), sl_x1, prect.1 + m.px(42.0) + sl_h),
            ));
            citems.push((
                Btn::TextBoxRadiusSlider,
                (sl_x0, prect.1 + m.px(72.0), sl_x1, prect.1 + m.px(72.0) + sl_h),
            ));
            citems.push((
                Btn::TextBoxPadSlider,
                (sl_x0, prect.1 + m.px(102.0), sl_x1, prect.1 + m.px(102.0) + sl_h),
            ));
            let cy0 = prect.1 + m.px(136.0);
            let dot_w = m.px(30.0);
            let dot_h = m.px(30.0);
            for i in 0..TEXT_DECO_COLORS.len() {
                let cx0 = prect.0 + p + i as i32 * (dot_w + m.px(6.0));
                citems.push((Btn::TextBoxColor(i), (cx0, cy0, cx0 + dot_w, cy0 + dot_h)));
            }
        } else {
            let item_h = if group == Group::TextFont || group == Group::ArrowStyle {
                m.px(28.0)
            } else if matches!(
                group,
                Group::ShapeStyle | Group::LineStyle | Group::NumberStyle
            ) {
                m.px(30.0)
            } else {
                row_h
            };
            for (i, b) in list_btns.into_iter().enumerate() {
                let cy = py + pop_pad + i as i32 * (item_h + row_gap);
                citems.push((b, (prect.0 + pop_pad, cy, prect.2 - pop_pad, cy + item_h)));
            }
        }
        (group, prect, citems)
    });

    Some(Bar {
        outer,
        items,
        seps,
        pop,
        opts: opt,
        scale: m.scale(),
    })
}

/// 颜色槽位：先放彩虹边框当前色块（打开自定义 HSV 拾色器），再排 5 枚可配置快捷色（对齐 PixPin）。
fn push_color_slots(slots: &mut Vec<(Btn, f32)>) {
    slots.push((Btn::Opt(Opt::ColorPalette), 32.0));
    for i in 0..PALETTE.len() {
        slots.push((Btn::Opt(Opt::Color(i)), 32.0));
    }
}

fn opt_slots(tool: Tool) -> Option<Vec<(Btn, f32)>> {
    match tool {
        Tool::Rect | Tool::Ellipse => {
            let mut slots = vec![
                (Btn::Opt(Opt::ShapeStyleDrop), 48.0),
                (Btn::Opt(Opt::LineStyleDrop), 58.0),
                (Btn::Opt(Opt::Dec), 32.0),
                (Btn::Opt(Opt::ValueEdit), 52.0),
                (Btn::Opt(Opt::Inc), 32.0),
                (Btn::Slider, 52.0),
            ];
            push_color_slots(&mut slots);
            Some(slots)
        }
        Tool::Arrow => {
            let mut slots = vec![
                (Btn::Opt(Opt::ArrowStyleDrop), 54.0),
                (Btn::Opt(Opt::LineStyleDrop), 58.0),
                (Btn::Opt(Opt::Dec), 32.0),
                (Btn::Opt(Opt::ValueEdit), 52.0),
                (Btn::Opt(Opt::Inc), 32.0),
                (Btn::Slider, 52.0),
            ];
            push_color_slots(&mut slots);
            Some(slots)
        }
        Tool::Pen => {
            let mut slots = vec![
                (Btn::Opt(Opt::LineStyleDrop), 58.0),
                (Btn::Opt(Opt::Dec), 32.0),
                (Btn::Opt(Opt::ValueEdit), 52.0),
                (Btn::Opt(Opt::Inc), 32.0),
                (Btn::Slider, 52.0),
            ];
            push_color_slots(&mut slots);
            Some(slots)
        }
        Tool::Highlight => {
            let mut slots = vec![
                (Btn::Opt(Opt::Dec), 32.0),
                (Btn::Opt(Opt::ValueEdit), 54.0),
                (Btn::Opt(Opt::Inc), 32.0),
                (Btn::Slider, 52.0),
            ];
            push_color_slots(&mut slots);
            Some(slots)
        }
        Tool::Text => {
            let mut slots = vec![
                (Btn::Opt(Opt::TextBold), 32.0),
                (Btn::Opt(Opt::TextItalic), 32.0),
                (Btn::Opt(Opt::TextOutlineDrop), 42.0),
                (Btn::Opt(Opt::TextBoxDrop), 42.0),
                (Btn::Opt(Opt::TextFont), 78.0),
                (Btn::Opt(Opt::Dec), 32.0),
                (Btn::Opt(Opt::ValueEdit), 52.0),
                (Btn::Opt(Opt::Inc), 32.0),
                (Btn::Slider, 48.0),
            ];
            push_color_slots(&mut slots);
            Some(slots)
        }
        Tool::Number => {
            let mut slots = vec![
                (Btn::Opt(Opt::NumberStyleDrop), 48.0),
                (Btn::Opt(Opt::NumberSeqDec), 32.0),
                (Btn::Opt(Opt::NumberSeqVal), 44.0),
                (Btn::Opt(Opt::NumberSeqInc), 32.0),
                (Btn::Opt(Opt::Dec), 32.0),
                (Btn::Opt(Opt::ValueEdit), 52.0),
                (Btn::Opt(Opt::Inc), 32.0),
                (Btn::Slider, 48.0),
            ];
            push_color_slots(&mut slots);
            Some(slots)
        }
        // 马赛克 / 模糊：只提供模式切换、步进/直接输入与强度滑杆，绝不显示颜色选择器
        Tool::Mosaic => Some(vec![
            (Btn::Opt(Opt::MosaicPixel), 50.0),
            (Btn::Opt(Opt::MosaicBlur), 46.0),
            (Btn::Opt(Opt::Dec), 32.0),
            (Btn::Opt(Opt::ValueEdit), 56.0),
            (Btn::Opt(Opt::Inc), 32.0),
            (Btn::Slider, 56.0),
        ]),
        // 聚光灯：只提供形状切换、步进/直接输入与压暗强度滑杆，不显示颜色选择器
        Tool::Spotlight => Some(vec![
            (Btn::Opt(Opt::SpotRect), 46.0),
            (Btn::Opt(Opt::SpotEllipse), 46.0),
            (Btn::Opt(Opt::Dec), 32.0),
            (Btn::Opt(Opt::ValueEdit), 56.0),
            (Btn::Opt(Opt::Inc), 32.0),
            (Btn::Slider, 56.0),
        ]),
        Tool::Move | Tool::Picker | Tool::Sticker | Tool::Eraser => None,
    }
}

fn opt_label(tool: Tool, width_px: i32) -> String {
    match tool {
        Tool::Text | Tool::Number => format!("{} {}", tr("字号", "Size"), width_px + 12),
        Tool::Mosaic => format!("{} {}", tr("强度", "Str"), width_px),
        Tool::Spotlight => format!("{} {}", tr("压暗", "Dim"), width_px),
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
    let margin = ((track.2 - track.0) as f32 * 0.136).round() as i32;
    let inner_left = track.0 + margin;
    let inner_right = track.2 - margin;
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
        Tool::Sticker => ico::SMILE,
        Tool::Spotlight => ico::SPOTLIGHT,
        Tool::Eraser => ico::ERASER,
    }
}

fn group_icon(group: Group) -> char {
    match group {
        Group::Shapes => ico::SQUARE,
        Group::Brushes => ico::BRUSH,
        Group::Mosaic => ico::GRID_3X3,
        Group::More => ico::THREE_DOTS,
        Group::Collect => ico::PALETTE,
        Group::Sticker => ico::SMILE,
        Group::ColorPalette => ico::PALETTE,
        Group::ShapeStyle => ico::SQUARE,
        Group::ArrowStyle => ico::ARROW_UP_RIGHT,
        Group::LineStyle => ico::DASH,
        Group::NumberStyle => ico::NUMBER_1,
        Group::TextFont => ico::TYPE,
        Group::TextOutline => ico::TYPE,
        Group::TextBox => ico::SQUARE,
    }
}

fn group_active(app: &App, group: Group) -> bool {
    match group {
        Group::Shapes => {
            matches!(app.tool, Tool::Rect | Tool::Ellipse | Tool::Spotlight)
                || app.popup == Some(Group::Shapes)
        }
        Group::Brushes => {
            matches!(app.tool, Tool::Pen | Tool::Highlight) || app.popup == Some(Group::Brushes)
        }
        Group::Mosaic => app.tool == Tool::Mosaic || app.popup == Some(Group::Mosaic),
        Group::More => {
            matches!(app.tool, Tool::Picker | Tool::Sticker)
                || matches!(app.popup, Some(Group::More | Group::Sticker))
        }
        Group::Collect => app.popup == Some(Group::Collect),
        Group::Sticker => app.tool == Tool::Sticker || app.popup == Some(Group::Sticker),
        Group::ColorPalette
        | Group::ShapeStyle
        | Group::ArrowStyle
        | Group::LineStyle
        | Group::NumberStyle
        | Group::TextFont
        | Group::TextOutline
        | Group::TextBox => app.popup == Some(group),
    }
}

const FG: [u8; 3] = Role::TextPrimary.rgb(Theme::Light);
const FG_DIM: [u8; 3] = Role::TextSecondary.rgb(Theme::Light);
const ACCENT: [u8; 3] = Role::Accent.rgb(Theme::Light);
const SELECTED_FILL: [u8; 3] = Role::SelectedFill.rgb(Theme::Light);
const CARD: [u8; 3] = Role::Surface.rgb(Theme::Light);
const BORDER: [u8; 3] = Role::Border.rgb(Theme::Light);
const FG_DISABLED: [u8; 3] = [0xA9, 0xB3, 0xC2];

/// 圆角胶囊盒：柔和投影 + 1px 边 + 白底（主栏、参数行和弹层共用）。
fn widget_box(d: &mut Draw, r: Rect, radius: i32, shadow_alpha: u8) {
    d.tint(
        (r.0 - 2, r.1 + 2, r.2 + 2, r.3 + 5),
        radius + 2,
        [0, 0, 0],
        shadow_alpha,
    );
    d.tint(r, radius, BORDER, 255);
    d.tint(shrink(r, 1), (radius - 1).max(1), CARD, 252);
}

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
    pub left_align: bool,
}

/// 一张要贴到画布上的图片（贴纸缩略图 / 已放置的贴纸）。
pub struct ImageDraw {
    pub rect: Rect,
    /// BGRA 像素。
    pub bgra: std::sync::Arc<Vec<u8>>,
    pub w: u32,
    pub h: u32,
}

/// 自定义 HSV 拾色器的像素绘制区域几何（由 `paint_into` 直接写入后备缓冲）。
pub struct HsvPickerDraw {
    pub sv_rect: Rect,
    pub hue_rect: Rect,
    pub hsv: (f32, f32, f32),
}

pub struct Draw {
    pub tints: Vec<Tint>,
    pub glyphs: Vec<Glyph>,
    pub texts: Vec<Text>,
    pub images: Vec<ImageDraw>,
    pub graphics: Vec<GraphicDraw>,
    pub hsv_picker: Option<HsvPickerDraw>,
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
    let glyph_size = m.px(19.5);
    let glyph_small = m.px(16.5);
    if std::env::var("CLIPPIN_BAR_DEBUG").is_ok() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let mut line = format!(
                "origin={:?} bar=({},{},{},{})",
                app.origin, bar.outer.0, bar.outer.1, bar.outer.2, bar.outer.3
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
        texts: Vec::with_capacity(6),
        images: Vec::new(),
        graphics: Vec::with_capacity(12),
        hsv_picker: None,
    };
    let o = bar.outer;

    if let Some((group, prect, citems)) = &bar.pop {
        d.tint(
            (prect.0 - 2, prect.1 + 2, prect.2 + 2, prect.3 + 4),
            radius_surface,
            [0, 0, 0],
            22,
        );
        d.tint(*prect, radius_surface, BORDER, 255);
        d.tint(shrink(*prect, 1), radius_surface - 1, CARD, 254);

        if *group == Group::ColorPalette {
            // 标题栏：「选择颜色」+ 右上关闭 ×
            let p = m.px(12.0);
            d.glyph(
                ico::PALETTE,
                (prect.0 + p, prect.1 + m.px(6.0), prect.0 + p + m.px(18.0), prect.1 + m.px(28.0)),
                m.px(15.0),
                ACCENT,
            );
            d.texts.push(Text {
                rect: (prect.0 + p + m.px(22.0), prect.1 + m.px(6.0), prect.2 - m.px(36.0), prect.1 + m.px(28.0)),
                body: tr("选择颜色", "Pick Color").to_owned(),
                size: m.px(13.0),
                rgb: FG,
                left_align: true,
            });
            let mut sv_rect = (0, 0, 0, 0);
            let mut hue_rect = (0, 0, 0, 0);
            let cur_rgb = crate::color_picker::hsv_to_rgb(
                app.picker_hsv.0,
                app.picker_hsv.1,
                app.picker_hsv.2,
            );
            for (idx_item, (btn, r)) in citems.iter().enumerate() {
                let hovered = app.hover == Some(*btn);
                match btn {
                    Btn::PickerSv => {
                        sv_rect = *r;
                        d.tint((r.0 - 1, r.1 - 1, r.2 + 1, r.3 + 1), m.px(4.0), BORDER, 255);
                    }
                    Btn::PickerHue => {
                        hue_rect = *r;
                    }
                    Btn::PickerEyedropper => {
                        d.tint(*r, m.px(6.0), if hovered { ACCENT } else { BORDER }, 255);
                        d.tint(shrink(*r, 1), m.px(5.0), if hovered { SELECTED_FILL } else { CARD }, 255);
                        d.glyph(ico::EYEDROPPER, *r, m.px(16.0), if hovered { ACCENT } else { FG });
                    }
                    Btn::PickerFmt => {
                        d.tint(*r, m.px(6.0), if hovered { ACCENT } else { BORDER }, 255);
                        d.tint(shrink(*r, 1), m.px(5.0), CARD, 255);
                        let fmt_label = if app.picker_hex_mode_rgb { "RGB ▾" } else { "Hex ▾" };
                        d.texts.push(Text {
                            rect: *r,
                            body: fmt_label.to_owned(),
                            size: m.px(12.0),
                            rgb: if hovered { ACCENT } else { FG },
                            left_align: false,
                        });
                    }
                    Btn::PickerHex => {
                        let editing = app.picker_hex_edit.is_some();
                        d.tint(*r, m.px(6.0), if editing || hovered { ACCENT } else { BORDER }, 255);
                        d.tint(
                            shrink(*r, 1),
                            m.px(5.0),
                            if editing { SELECTED_FILL } else { CARD },
                            255,
                        );
                        // 左侧嵌一小枚当前颜色预览块
                        let sw = m.px(14.0);
                        let sy = (r.1 + r.3 - sw) / 2;
                        let sx = r.0 + m.px(6.0);
                        d.tint((sx, sy, sx + sw, sy + sw), m.px(3.0), BORDER, 255);
                        d.tint((sx + 1, sy + 1, sx + sw - 1, sy + sw - 1), m.px(2.0), cur_rgb, 255);
                        let body = if let Some(buf) = &app.picker_hex_edit {
                            format!("{buf}|")
                        } else if app.picker_hex_mode_rgb {
                            format!("{}, {}, {}", cur_rgb[0], cur_rgb[1], cur_rgb[2])
                        } else {
                            format!("#{:02x}{:02x}{:02x}", cur_rgb[0], cur_rgb[1], cur_rgb[2])
                        };
                        d.texts.push(Text {
                            rect: (sx + sw + m.px(6.0), r.1, r.2 - m.px(4.0), r.3),
                            body,
                            size: m.px(12.0),
                            rgb: if editing { ACCENT } else { FG },
                            left_align: true,
                        });
                    }
                    Btn::PickerOk => {
                        let fill = if hovered { [0x11, 0x4F, 0xC4] } else { ACCENT };
                        d.tint(*r, m.px(6.0), fill, 255);
                        d.texts.push(Text {
                            rect: *r,
                            body: tr("确认", "OK").to_owned(),
                            size: m.px(12.5),
                            rgb: [255, 255, 255],
                            left_align: false,
                        });
                    }
                    Btn::PickerCancel => {
                        if idx_item == 0 {
                            // 右上角 × 按钮
                            if hovered {
                                d.tint(*r, m.px(5.0), [0, 0, 0], 14);
                            }
                            d.glyph(action(ActionId::Close).icon.code(), *r, m.px(14.0), if hovered { ACCENT } else { FG_DIM });
                        } else {
                            // 底部「取消」按钮
                            d.tint(*r, m.px(6.0), if hovered { ACCENT } else { BORDER }, 255);
                            d.tint(shrink(*r, 1), m.px(5.0), if hovered { SELECTED_FILL } else { CARD }, 255);
                            d.texts.push(Text {
                                rect: *r,
                                body: tr("取消", "Cancel").to_owned(),
                                size: m.px(12.5),
                                rgb: if hovered { ACCENT } else { FG },
                                left_align: false,
                            });
                        }
                    }
                    _ => {}
                }
            }
            d.hsv_picker = Some(HsvPickerDraw {
                sv_rect,
                hue_rect,
                hsv: app.picker_hsv,
            });
        } else if matches!(
            group,
            Group::ShapeStyle | Group::ArrowStyle | Group::LineStyle | Group::NumberStyle
        ) {
            // 纯图形下拉选框（对齐 PixPin：蓝底白图形表示当前选中项，无多余文字）
            for (btn, r) in citems {
                let hovered = app.hover == Some(*btn);
                let (active, kind) = match btn {
                    Btn::Opt(Opt::ShapeHollow) => (
                        !app.shape_filled && !app.rect_rounded,
                        if app.tool == Tool::Ellipse {
                            GraphicKind::EllipsePreview { filled: false }
                        } else {
                            GraphicKind::RectPreview { filled: false, rounded: false }
                        },
                    ),
                    Btn::Opt(Opt::ShapeHollowRound) => (
                        !app.shape_filled && app.rect_rounded,
                        GraphicKind::RectPreview { filled: false, rounded: true },
                    ),
                    Btn::Opt(Opt::ShapeFilled) => (
                        app.shape_filled && !app.rect_rounded,
                        if app.tool == Tool::Ellipse {
                            GraphicKind::EllipsePreview { filled: true }
                        } else {
                            GraphicKind::RectPreview { filled: true, rounded: false }
                        },
                    ),
                    Btn::Opt(Opt::ShapeFilledRound) => (
                        app.shape_filled && app.rect_rounded,
                        GraphicKind::RectPreview { filled: true, rounded: true },
                    ),
                    Btn::Opt(Opt::ArrowKind(st)) => (
                        app.arrow_style == *st,
                        GraphicKind::Arrow(*st),
                    ),
                    Btn::Opt(Opt::LineSolid) => (
                        app.line_style == LineStyle::Solid,
                        GraphicKind::Line(LineStyle::Solid),
                    ),
                    Btn::Opt(Opt::LineDashed) => (
                        app.line_style == LineStyle::Dashed,
                        GraphicKind::Line(LineStyle::Dashed),
                    ),
                    Btn::Opt(Opt::LineDotted) => (
                        app.line_style == LineStyle::Dotted,
                        GraphicKind::Line(LineStyle::Dotted),
                    ),
                    Btn::Opt(Opt::NumberSolid) => (
                        !app.number_hollow,
                        GraphicKind::NumberPreview { hollow: false },
                    ),
                    Btn::Opt(Opt::NumberHollow) => (
                        app.number_hollow,
                        GraphicKind::NumberPreview { hollow: true },
                    ),
                    _ => (false, GraphicKind::Line(LineStyle::Solid)),
                };
                if active {
                    d.tint(shrink(*r, 1), radius_btn, ACCENT, 255);
                } else if hovered {
                    d.tint(shrink(*r, 1), radius_btn, SELECTED_FILL, 255);
                }
                let gcol = if active {
                    [255, 255, 255]
                } else if hovered {
                    ACCENT
                } else {
                    FG
                };
                d.graphics.push(GraphicDraw {
                    rect: (r.0 + m.px(6.0), r.1, r.2 - m.px(6.0), r.3),
                    kind,
                    rgb: gcol,
                });
            }
        } else if *group == Group::TextFont {
            // 常用本地系统字体下拉列表
            let fonts = app.config.shot_font_list();
            let cur_font = app.text_font_name();
            for (btn, r) in citems {
                if let Btn::PopFont(idx) = *btn {
                    if let Some(face) = fonts.get(idx) {
                        let hovered = app.hover == Some(*btn);
                        let active = face.eq_ignore_ascii_case(&cur_font);
                        if active {
                            d.tint(shrink(*r, 1), radius_btn, ACCENT, 255);
                        } else if hovered {
                            d.tint(shrink(*r, 1), radius_btn, SELECTED_FILL, 255);
                        }
                        let fg = if active {
                            [255, 255, 255]
                        } else if hovered {
                            ACCENT
                        } else {
                            FG
                        };
                        let label = clippin_core::fonts::short_font_label(face);
                        d.texts.push(Text {
                            rect: (r.0 + m.px(10.0), r.1, r.2 - m.px(8.0), r.3),
                            body: label,
                            size: m.px(12.0),
                            rgb: fg,
                            left_align: true,
                        });
                    }
                }
            }
        } else if *group == Group::TextOutline {
            // 对齐 PixPin 文字描边弹层：开关 + 描边大小滑块 + 6 色点
            let p = m.px(12.0);
            for (btn, r) in citems {
                let hovered = app.hover == Some(*btn);
                match *btn {
                    Btn::TextOutlineToggle => {
                        let on = app.text_outline;
                        d.tint(*r, m.px(6.0), if on { SELECTED_FILL } else if hovered { [0, 0, 0] } else { [0xF1, 0xF5, 0xF9] }, if !on && hovered { 18 } else { 255 });
                        d.texts.push(Text {
                            rect: *r,
                            body: if on {
                                tr("✓ 已启用文字描边（点击关闭）", "✓ Text Outline On (Click to disable)")
                            } else {
                                tr("启用文字描边（点击开启）", "Enable Text Outline")
                            }
                            .to_owned(),
                            size: m.px(12.0),
                            rgb: if on { ACCENT } else { FG },
                            left_align: false,
                        });
                    }
                    Btn::TextOutlineSlider => {
                        d.texts.push(Text {
                            rect: (prect.0 + p, r.1, r.0 - m.px(4.0), r.3),
                            body: tr("描边大小", "Width").to_owned(),
                            size: m.px(12.0),
                            rgb: FG_DIM,
                            left_align: true,
                        });
                        draw_popup_slider(
                            &mut d,
                            *r,
                            (app.text_outline_width.clamp(1, 6) - 1) as f32 / 5.0,
                            m,
                        );
                        d.texts.push(Text {
                            rect: (r.2 + m.px(4.0), r.1, prect.2 - p, r.3),
                            body: app.text_outline_width.to_string(),
                            size: m.px(12.0),
                            rgb: FG,
                            left_align: false,
                        });
                    }
                    Btn::TextOutlineColor(i) => {
                        if let Some(&rgb) = TEXT_DECO_COLORS.get(i) {
                            draw_popup_color_dot(
                                &mut d,
                                *r,
                                rgb,
                                app.text_outline_color == rgb,
                                hovered,
                                m,
                            );
                        }
                    }
                    _ => {}
                }
            }
        } else if *group == Group::TextBox {
            // 对齐 PixPin 文本框弹层：开关 + 不透明度/圆角/内边距三滑块 + 6 背景色点
            let p = m.px(12.0);
            for (btn, r) in citems {
                let hovered = app.hover == Some(*btn);
                match *btn {
                    Btn::TextBoxToggle => {
                        let on = app.text_box;
                        d.tint(*r, m.px(6.0), if on { SELECTED_FILL } else if hovered { [0, 0, 0] } else { [0xF1, 0xF5, 0xF9] }, if !on && hovered { 18 } else { 255 });
                        d.texts.push(Text {
                            rect: *r,
                            body: if on {
                                tr("✓ 已启用文本框（点击关闭）", "✓ Text Box On (Click to disable)")
                            } else {
                                tr("启用文本框（点击开启）", "Enable Text Box")
                            }
                            .to_owned(),
                            size: m.px(12.0),
                            rgb: if on { ACCENT } else { FG },
                            left_align: false,
                        });
                    }
                    Btn::TextBoxOpacitySlider => {
                        d.texts.push(Text {
                            rect: (prect.0 + p, r.1, r.0 - m.px(4.0), r.3),
                            body: tr("不透明度", "Opacity").to_owned(),
                            size: m.px(12.0),
                            rgb: FG_DIM,
                            left_align: true,
                        });
                        draw_popup_slider(&mut d, *r, app.text_box_opacity.min(100) as f32 / 100.0, m);
                        d.texts.push(Text {
                            rect: (r.2 + m.px(4.0), r.1, prect.2 - p, r.3),
                            body: app.text_box_opacity.to_string(),
                            size: m.px(12.0),
                            rgb: FG,
                            left_align: false,
                        });
                    }
                    Btn::TextBoxRadiusSlider => {
                        d.texts.push(Text {
                            rect: (prect.0 + p, r.1, r.0 - m.px(4.0), r.3),
                            body: tr("圆角", "Radius").to_owned(),
                            size: m.px(12.0),
                            rgb: FG_DIM,
                            left_align: true,
                        });
                        draw_popup_slider(&mut d, *r, app.text_box_radius.clamp(0, 20) as f32 / 20.0, m);
                        d.texts.push(Text {
                            rect: (r.2 + m.px(4.0), r.1, prect.2 - p, r.3),
                            body: app.text_box_radius.to_string(),
                            size: m.px(12.0),
                            rgb: FG,
                            left_align: false,
                        });
                    }
                    Btn::TextBoxPadSlider => {
                        d.texts.push(Text {
                            rect: (prect.0 + p, r.1, r.0 - m.px(4.0), r.3),
                            body: tr("内边距", "Padding").to_owned(),
                            size: m.px(12.0),
                            rgb: FG_DIM,
                            left_align: true,
                        });
                        draw_popup_slider(&mut d, *r, (app.text_box_pad.clamp(2, 24) - 2) as f32 / 22.0, m);
                        d.texts.push(Text {
                            rect: (r.2 + m.px(4.0), r.1, prect.2 - p, r.3),
                            body: app.text_box_pad.to_string(),
                            size: m.px(12.0),
                            rgb: FG,
                            left_align: false,
                        });
                    }
                    Btn::TextBoxColor(i) => {
                        if let Some(&rgb) = TEXT_DECO_COLORS.get(i) {
                            draw_popup_color_dot(
                                &mut d,
                                *r,
                                rgb,
                                app.text_box_bg == rgb,
                                hovered,
                                m,
                            );
                        }
                    }
                    _ => {}
                }
            }
        } else {
            for (btn, r) in citems {
                let hovered = app.hover == Some(*btn);
                match btn {
                    Btn::StickerPick(_) => {
                        if hovered {
                            d.tint(shrink(*r, 1), radius_btn, ACCENT, 30);
                        }
                    }
                    Btn::StickerPrev | Btn::StickerNext => {
                        if hovered {
                            d.tint(shrink(*r, 1), radius_btn, ACCENT, 22);
                        }
                        let ch = if *btn == Btn::StickerPrev {
                            ico::ARROW_LEFT
                        } else {
                            ico::CHEVRON_RIGHT
                        };
                        d.glyph(ch, *r, glyph_small, FG);
                    }
                    _ => {
                        let (icon, label_txt, active) = match btn {
                            Btn::PopTool(_) | Btn::Tool(_) => {
                                let t = tool_of(*btn).unwrap_or(Tool::Rect);
                                (tool_icon(t), t.label(), app.tool == t)
                            }
                            Btn::Opt(Opt::MosaicPixel) => (
                                ico::GRID_3X3,
                                tr("像素马赛克", "Pixel Mosaic"),
                                app.tool == Tool::Mosaic && !app.mosaic_blur,
                            ),
                            Btn::Opt(Opt::MosaicBlur) => (
                                ico::BLUR,
                                tr("平滑模糊", "Smooth Blur"),
                                app.tool == Tool::Mosaic && app.mosaic_blur,
                            ),
                            Btn::CollectEmoji => (
                                action(ActionId::Collect).icon.code(),
                                tr("收藏到表情包", "Save to Emoji"),
                                false,
                            ),
                            Btn::CollectFolder => (
                                action(ActionId::QuickSave).icon.code(),
                                tr("存到收藏夹", "Save to Favorites"),
                                false,
                            ),
                            _ => (ico::THREE_DOTS, "", false),
                        };
                        if active {
                            d.tint(shrink(*r, 1), radius_btn, SELECTED_FILL, 255);
                        } else if hovered {
                            d.tint(shrink(*r, 1), radius_btn, [0, 0, 0], 14);
                        }
                        let fg = if active || hovered { ACCENT } else { FG };
                        d.glyph(
                            icon,
                            (r.0 + m.px(10.0), r.1, r.0 + m.px(10.0) + glyph_small, r.3),
                            glyph_small,
                            fg,
                        );
                        d.texts.push(Text {
                            rect: (r.0 + m.px(36.0), r.1, r.2 - m.px(8.0), r.3),
                            body: label_txt.to_owned(),
                            size: m.px(Metrics::FONT_SECONDARY),
                            rgb: fg,
                            left_align: true,
                        });
                    }
                }
            }
        }
        // 贴纸缩略图：按当前页把对应表情的图片塞进 images 通道。
        if *group == Group::Sticker {
            let start = app.sticker_page * 10;
            for (btn, r) in citems {
                if let Btn::StickerPick(slot) = btn {
                    if let Some(s) = app.sticker_src.get(start + *slot) {
                        let pad = m.px(2.0);
                        d.images.push(ImageDraw {
                            rect: (r.0 + pad, r.1 + pad, r.2 - pad, r.3 - pad),
                            bgra: s.bgra.clone(),
                            w: s.w,
                            h: s.h,
                        });
                    }
                }
            }
        }
    }

    // 主条：柔和投影 + 1px 边 + 白底 + 左端 PixPin 握把
    widget_box(&mut d, o, radius_surface, 16);
    let grip_rect = (
        o.0 + m.px(4.0),
        o.1,
        o.0 + m.px(PAD_DIP) + m.px(GRIP_DIP) - m.px(2.0),
        o.3,
    );
    d.glyph(ico::GRIP, grip_rect, m.px(16.0), FG_DISABLED);

    let copy_radius = m.px(8.0);
    for (btn, r) in &bar.items {
        let hovered = app.hover == Some(*btn);
        let active = match btn {
            Btn::Group(g) => group_active(app, *g),
            Btn::Copy => false,
            _ => tool_of(*btn) == Some(app.tool),
        };
        if matches!(btn, Btn::Copy) {
            let fill = if hovered { [0x11, 0x4F, 0xC4] } else { ACCENT };
            d.tint(shrink(*r, 1), copy_radius, fill, 255);
            d.glyph(
                action(ActionId::Copy).icon.code(),
                *r,
                m.px(17.5),
                [255, 255, 255],
            );
            continue;
        }
        if active {
            d.tint(shrink(*r, 1), copy_radius, SELECTED_FILL, 255);
        } else if hovered {
            d.tint(shrink(*r, 1), copy_radius, [0, 0, 0], 16);
        }
        let redo_disabled = matches!(btn, Btn::Redo) && app.redo.is_empty();
        let fg = if redo_disabled {
            FG_DISABLED
        } else if active {
            ACCENT
        } else {
            FG
        };
        match btn {
            Btn::Group(g) => {
                let cur = match g {
                    Group::Shapes => tool_icon(match app.tool {
                        Tool::Ellipse => Tool::Ellipse,
                        Tool::Spotlight => Tool::Spotlight,
                        _ => Tool::Rect,
                    }),
                    Group::Brushes => tool_icon(match app.tool {
                        Tool::Highlight => Tool::Highlight,
                        _ => Tool::Pen,
                    }),
                    Group::Mosaic => {
                        if app.mosaic_blur {
                            ico::BLUR
                        } else {
                            ico::GRID_3X3
                        }
                    }
                    Group::More => group_icon(Group::More),
                    Group::Collect => group_icon(Group::Collect),
                    Group::Sticker => group_icon(Group::Sticker),
                    Group::ColorPalette => group_icon(Group::ColorPalette),
                    Group::ShapeStyle => group_icon(Group::ShapeStyle),
                    Group::ArrowStyle => group_icon(Group::ArrowStyle),
                    Group::LineStyle => group_icon(Group::LineStyle),
                    Group::NumberStyle => group_icon(Group::NumberStyle),
                    Group::TextFont => group_icon(Group::TextFont),
                    Group::TextOutline => group_icon(Group::TextOutline),
                    Group::TextBox => group_icon(Group::TextBox),
                };
                if matches!(g, Group::Shapes | Group::Brushes | Group::Mosaic) {
                    // 图标靠左 + 右侧精致小向下箭头（对齐 PixPin 分组按钮）
                    let icon_r = (r.0, r.1, r.2 - m.px(10.0), r.3);
                    let chev_r = (r.2 - m.px(12.0), r.1 + m.px(1.0), r.2 - m.px(1.0), r.3);
                    d.glyph(cur, icon_r, glyph_size, fg);
                    d.glyph(ico::CHEVRON_DOWN, chev_r, m.px(10.0), if active { ACCENT } else { FG_DIM });
                } else {
                    d.glyph(cur, *r, glyph_size, fg);
                }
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
            Btn::StickerPick(_) | Btn::StickerPrev | Btn::StickerNext => {}
            Btn::CollectEmoji => d.glyph(
                action(ActionId::Collect).icon.code(),
                *r,
                glyph_size,
                fg,
            ),
            Btn::CollectFolder => d.glyph(
                action(ActionId::QuickSave).icon.code(),
                *r,
                glyph_size,
                fg,
            ),
            Btn::Opt(_)
            | Btn::Slider
            | Btn::PickerSv
            | Btn::PickerHue
            | Btn::PickerEyedropper
            | Btn::PickerFmt
            | Btn::PickerHex
            | Btn::PickerOk
            | Btn::PickerCancel
            | Btn::TextOutlineToggle
            | Btn::TextOutlineSlider
            | Btn::TextOutlineColor(_)
            | Btn::TextBoxToggle
            | Btn::TextBoxOpacitySlider
            | Btn::TextBoxRadiusSlider
            | Btn::TextBoxPadSlider
            | Btn::TextBoxColor(_)
            | Btn::PopFont(_) => {}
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
            Btn::PopColor(i) | Btn::PopExtColor(i) => {
                let rgb = PALETTE.get(*i).copied().unwrap_or(app.custom);
                let d2 = m.px(9.0);
                let center = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
                d.tint(
                    (center.0 - d2, center.1 - d2, center.0 + d2, center.1 + d2),
                    d2,
                    rgb,
                    255,
                );
            }
            Btn::Copy => {}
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
            BORDER,
            255,
        );
    }

    if let Some(row) = &bar.opts {
        let r_o = row.outer;
        let palette = app.config.shot_palette();
        widget_box(&mut d, r_o, radius_surface - 1, 12);
        // 模式按钮、数值/滑杆、色点之间的分隔竖线
        let mut prev_group = 0u8;
        for (btn, r) in &row.items {
            let group = match btn {
                Btn::Slider | Btn::Opt(Opt::Dec | Opt::Inc | Opt::ValueEdit) => 2,
                Btn::Opt(Opt::Color(_) | Opt::ColorPalette) => 3,
                _ => 1,
            };
            if prev_group != 0 && group != prev_group {
                let sx = r.0 - m.px(SEP_DIP) / 2;
                d.tint(
                    (sx, r_o.1 + m.px(8.0), sx + 1, r_o.3 - m.px(8.0)),
                    0,
                    BORDER,
                    255,
                );
            }
            prev_group = group;
        }
        for (btn, r) in &row.items {
            let hovered = app.hover == Some(*btn);
            let c = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
            match btn {
                Btn::Opt(Opt::NumberSeqDec) => {
                    let pill = (r.0 + m.px(3.0), r.1 + m.px(5.0), r.2 - m.px(3.0), r.3 - m.px(5.0));
                    if hovered {
                        d.tint(pill, m.px(6.0), [0, 0, 0], 14);
                    }
                    d.texts.push(Text {
                        rect: pill,
                        body: "‹".to_owned(),
                        size: m.px(14.0),
                        rgb: if hovered { ACCENT } else { FG },
                        left_align: false,
                    });
                }
                Btn::Opt(Opt::NumberSeqInc) => {
                    let pill = (r.0 + m.px(3.0), r.1 + m.px(5.0), r.2 - m.px(3.0), r.3 - m.px(5.0));
                    if hovered {
                        d.tint(pill, m.px(6.0), [0, 0, 0], 14);
                    }
                    d.texts.push(Text {
                        rect: pill,
                        body: "›".to_owned(),
                        size: m.px(14.0),
                        rgb: if hovered { ACCENT } else { FG },
                        left_align: false,
                    });
                }
                Btn::Opt(Opt::NumberSeqVal) => {
                    let editing = app.number_seq_edit.is_some();
                    let pill = (r.0 + m.px(1.0), r.1 + m.px(5.0), r.2 - m.px(1.0), r.3 - m.px(5.0));
                    d.tint(pill, m.px(6.0), if editing || hovered { ACCENT } else { BORDER }, 255);
                    d.tint(shrink(pill, 1), m.px(5.0), if editing { SELECTED_FILL } else { CARD }, 255);
                    let body = if let Some(buf) = &app.number_seq_edit {
                        format!("#{buf}|")
                    } else {
                        format!("#{}", app.next_number)
                    };
                    d.texts.push(Text {
                        rect: pill,
                        body,
                        size: m.px(12.0),
                        rgb: if editing || hovered { ACCENT } else { FG },
                        left_align: false,
                    });
                }
                Btn::Opt(Opt::TextOutlineDrop) => {
                    let active = app.text_outline || app.popup == Some(Group::TextOutline);
                    let pill = (r.0 + m.px(2.0), r.1 + m.px(5.0), r.2 - m.px(2.0), r.3 - m.px(5.0));
                    if active {
                        d.tint(pill, m.px(6.0), SELECTED_FILL, 255);
                    } else if hovered {
                        d.tint(pill, m.px(6.0), [0, 0, 0], 14);
                    }
                    d.texts.push(Text {
                        rect: pill,
                        body: tr("描边", "Stroke").to_owned(),
                        size: m.px(11.5),
                        rgb: if active || hovered { ACCENT } else { FG },
                        left_align: false,
                    });
                }
                Btn::Opt(Opt::TextBoxDrop) => {
                    let active = app.text_box || app.popup == Some(Group::TextBox);
                    let pill = (r.0 + m.px(2.0), r.1 + m.px(5.0), r.2 - m.px(2.0), r.3 - m.px(5.0));
                    if active {
                        d.tint(pill, m.px(6.0), SELECTED_FILL, 255);
                    } else if hovered {
                        d.tint(pill, m.px(6.0), [0, 0, 0], 14);
                    }
                    d.texts.push(Text {
                        rect: pill,
                        body: tr("框", "Box").to_owned(),
                        size: m.px(11.5),
                        rgb: if active || hovered { ACCENT } else { FG },
                        left_align: false,
                    });
                }
                Btn::Opt(Opt::Dec) => {
                    let pill = (r.0 + m.px(3.0), r.1 + m.px(5.0), r.2 - m.px(3.0), r.3 - m.px(5.0));
                    if hovered {
                        d.tint(pill, m.px(6.0), [0, 0, 0], 14);
                    }
                    d.glyph(ico::DASH, pill, m.px(14.0), if hovered { ACCENT } else { FG });
                }
                Btn::Opt(Opt::Inc) => {
                    let pill = (r.0 + m.px(3.0), r.1 + m.px(5.0), r.2 - m.px(3.0), r.3 - m.px(5.0));
                    if hovered {
                        d.tint(pill, m.px(6.0), [0, 0, 0], 14);
                    }
                    d.glyph(ico::PLUS, pill, m.px(14.0), if hovered { ACCENT } else { FG });
                }
                Btn::Opt(Opt::ValueEdit) => {
                    let editing = app.size_edit.is_some();
                    let pill = (r.0 + m.px(1.0), r.1 + m.px(5.0), r.2 - m.px(1.0), r.3 - m.px(5.0));
                    let border_col = if editing || hovered { ACCENT } else { BORDER };
                    d.tint(pill, m.px(6.0), border_col, 255);
                    d.tint(
                        shrink(pill, 1),
                        m.px(5.0),
                        if editing { SELECTED_FILL } else { CARD },
                        255,
                    );
                    let body = if let Some(buf) = &app.size_edit {
                        format!("{buf}|")
                    } else {
                        opt_label(app.tool, app.width_px)
                    };
                    d.texts.push(Text {
                        rect: pill,
                        body,
                        size: m.px(12.0),
                        rgb: if editing || hovered { ACCENT } else { FG },
                        left_align: false,
                    });
                }
                Btn::Opt(
                    drop @ (Opt::ShapeStyleDrop
                    | Opt::ArrowStyleDrop
                    | Opt::LineStyleDrop
                    | Opt::NumberStyleDrop),
                ) => {
                    let (open, kind) = match drop {
                        Opt::ShapeStyleDrop => (
                            app.popup == Some(Group::ShapeStyle),
                            if app.tool == Tool::Ellipse {
                                GraphicKind::EllipsePreview {
                                    filled: app.shape_filled,
                                }
                            } else {
                                GraphicKind::RectPreview {
                                    filled: app.shape_filled,
                                    rounded: app.rect_rounded,
                                }
                            },
                        ),
                        Opt::ArrowStyleDrop => (
                            app.popup == Some(Group::ArrowStyle),
                            GraphicKind::Arrow(app.arrow_style),
                        ),
                        Opt::LineStyleDrop => (
                            app.popup == Some(Group::LineStyle),
                            GraphicKind::Line(app.line_style),
                        ),
                        Opt::NumberStyleDrop => (
                            app.popup == Some(Group::NumberStyle),
                            GraphicKind::NumberPreview {
                                hollow: app.number_hollow,
                            },
                        ),
                        _ => (false, GraphicKind::Line(LineStyle::Solid)),
                    };
                    let pill = (r.0 + m.px(2.0), r.1 + m.px(4.0), r.2 - m.px(2.0), r.3 - m.px(4.0));
                    if open {
                        d.tint(pill, m.px(6.0), SELECTED_FILL, 255);
                    } else if hovered {
                        d.tint(pill, m.px(6.0), [0, 0, 0], 14);
                    }
                    let fg = if open || hovered { ACCENT } else { FG };
                    let g_rect = (pill.0 + m.px(3.0), pill.1, pill.2 - m.px(13.0), pill.3);
                    let chev_r = (pill.2 - m.px(14.0), pill.1 + m.px(1.0), pill.2 - m.px(2.0), pill.3);
                    d.graphics.push(GraphicDraw {
                        rect: g_rect,
                        kind,
                        rgb: fg,
                    });
                    d.glyph(ico::CHEVRON_DOWN, chev_r, m.px(10.0), if open { ACCENT } else { FG_DIM });
                }
                Btn::Opt(Opt::TextFont) => {
                    let open = app.popup == Some(Group::TextFont);
                    let pill = (r.0 + m.px(2.0), r.1 + m.px(4.0), r.2 - m.px(2.0), r.3 - m.px(4.0));
                    if open {
                        d.tint(pill, m.px(6.0), SELECTED_FILL, 255);
                    } else if hovered {
                        d.tint(pill, m.px(6.0), [0, 0, 0], 14);
                    }
                    let fg = if open || hovered { ACCENT } else { FG };
                    let raw_label = clippin_core::fonts::short_font_label(&app.text_font_name());
                    let shown: String = raw_label.chars().take(7).collect();
                    d.texts.push(Text {
                        rect: (pill.0 + m.px(4.0), pill.1, pill.2 - m.px(14.0), pill.3),
                        body: shown,
                        size: m.px(11.5),
                        rgb: fg,
                        left_align: false,
                    });
                    let chev_r = (pill.2 - m.px(14.0), pill.1 + m.px(1.0), pill.2 - m.px(2.0), pill.3);
                    d.glyph(ico::CHEVRON_DOWN, chev_r, m.px(10.0), if open { ACCENT } else { FG_DIM });
                }
                Btn::Opt(
                    mode @ (Opt::TextBold
                    | Opt::TextItalic
                    | Opt::MosaicPixel
                    | Opt::MosaicBlur
                    | Opt::SpotRect
                    | Opt::SpotEllipse),
                ) => {
                    let (active, text): (bool, &str) = match mode {
                        Opt::TextBold => (app.text_bold, "B"),
                        Opt::TextItalic => (app.text_italic, "I"),
                        Opt::MosaicPixel => (!app.mosaic_blur, tr("马赛克", "Mosaic")),
                        Opt::MosaicBlur => (app.mosaic_blur, tr("模糊", "Blur")),
                        Opt::SpotRect => (!app.spotlight_round, tr("矩形", "Rect")),
                        Opt::SpotEllipse => (app.spotlight_round, tr("椭圆", "Oval")),
                        _ => (false, ""),
                    };
                    let pill = (r.0 + m.px(2.0), r.1 + m.px(5.0), r.2 - m.px(2.0), r.3 - m.px(5.0));
                    if active {
                        d.tint(pill, m.px(6.0), SELECTED_FILL, 255);
                    } else if hovered {
                        d.tint(pill, m.px(6.0), [0, 0, 0], 14);
                    }
                    d.texts.push(Text {
                        rect: pill,
                        body: text.to_owned(),
                        size: m.px(12.0),
                        rgb: if active || hovered { ACCENT } else { FG },
                        left_align: false,
                    });
                }
                Btn::Slider => {
                    // 浅色轨道 + 已填充段 + 主色圆形滑块
                    let margin = m.px(6.0);
                    let left = r.0 + margin;
                    let right = r.2 - margin;
                    let cy = c.1;
                    let half = m.px(2.0).max(1);
                    d.tint((left, cy - half, right, cy + half), half, [0xDC, 0xE3, 0xEC], 255);
                    let t = ((app.width_px.clamp(1, 12) - 1) as f32) / 11.0;
                    let kx = left + (((right - left) as f32) * t).round() as i32;
                    if kx > left {
                        d.tint((left, cy - half, kx, cy + half), half, ACCENT, 255);
                    }
                    let knob = m.px(6.0);
                    d.tint((kx - knob, cy - knob, kx + knob, cy + knob), knob, ACCENT, 255);
                }
                Btn::Opt(Opt::Color(i)) => {
                    let rgb = palette.get(*i).copied().unwrap_or(app.custom);
                    let picked = *i == app.color_index;
                    let radius = m.px(8.0);
                    let dot = m.px(8.0);
                    if hovered && !picked {
                        let halo = radius + m.px(3.0);
                        d.tint(
                            (c.0 - halo, c.1 - halo, c.0 + halo, c.1 + halo),
                            halo,
                            [0, 0, 0],
                            18,
                        );
                    }
                    if rgb[0] > 220 && rgb[1] > 220 && rgb[2] > 220 {
                        d.tint((c.0 - dot, c.1 - dot, c.0 + dot, c.1 + dot), dot, BORDER, 255);
                        d.tint(
                            (c.0 - dot + 1, c.1 - dot + 1, c.0 + dot - 1, c.1 + dot - 1),
                            (dot - 1).max(1),
                            rgb,
                            255,
                        );
                    } else {
                        d.tint((c.0 - dot, c.1 - dot, c.0 + dot, c.1 + dot), dot, rgb, 255);
                    }
                    if picked {
                        let lum = rgb[0] as u32 * 3 + rgb[1] as u32 * 6 + rgb[2] as u32;
                        let ck_col = if lum > 1800 { FG } else { [255, 255, 255] };
                        let ck = m.px(8.0);
                        d.glyph(
                            clippin_ui_kit::IconId::Check.code(),
                            (c.0 - ck, c.1 - ck, c.0 + ck, c.1 + ck),
                            m.px(12.0),
                            ck_col,
                        );
                    }
                }
                Btn::Opt(Opt::ColorPalette) => {
                    // 彩虹外框 + 当前活动颜色内填（对齐 PixPin，点击弹出自定义 HSV 拾色器）
                    let open = app.popup == Some(Group::ColorPalette);
                    let pill = (r.0 + m.px(2.0), r.1 + m.px(4.0), r.2 - m.px(2.0), r.3 - m.px(4.0));
                    if open {
                        d.tint(pill, m.px(6.0), SELECTED_FILL, 255);
                    } else if hovered {
                        d.tint(pill, m.px(6.0), [0, 0, 0], 14);
                    }
                    let sw = m.px(10.0);
                    d.graphics.push(GraphicDraw {
                        rect: (c.0 - sw, c.1 - sw, c.0 + sw, c.1 + sw),
                        kind: GraphicKind::RainbowSwatch(app.color()),
                        rgb: app.color(),
                    });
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
                // 参数行挂在主条下方时，气泡让到参数行下面，别压在滑杆上
                if let Some(row) = &bar.opts {
                    if row.outer.1 >= anchor.3 && row.outer.3 + m.px(8.0) > y {
                        y = row.outer.3 + m.px(8.0);
                    }
                }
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
                    left_align: false,
                });
            }
        }
    }

    Some(d)
}

fn draw_popup_slider(d: &mut Draw, r: Rect, t: f32, m: Metrics) {
    let margin = m.px(6.0);
    let left = r.0 + margin;
    let right = r.2 - margin;
    let cy = (r.1 + r.3) / 2;
    let half = m.px(2.5).max(2);
    d.tint((left, cy - half, right, cy + half), half, [0xDC, 0xE3, 0xEC], 255);
    let kx = left + (((right - left) as f32) * t.clamp(0.0, 1.0)).round() as i32;
    if kx > left {
        d.tint((left, cy - half, kx, cy + half), half, ACCENT, 255);
    }
    let knob = m.px(6.5);
    d.tint((kx - knob, cy - knob, kx + knob, cy + knob), knob, ACCENT, 255);
    let inner = (knob - m.px(2.0)).max(2);
    d.tint((kx - inner, cy - inner, kx + inner, cy + inner), inner, [255, 255, 255], 255);
}

fn draw_popup_color_dot(d: &mut Draw, r: Rect, rgb: [u8; 3], picked: bool, hovered: bool, m: Metrics) {
    let c = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
    let dot = m.px(8.5);
    if picked {
        let halo = dot + m.px(3.0);
        d.tint((c.0 - halo, c.1 - halo, c.0 + halo, c.1 + halo), halo, ACCENT, 255);
        let gap = dot + m.px(1.5);
        d.tint((c.0 - gap, c.1 - gap, c.0 + gap, c.1 + gap), gap, [255, 255, 255], 255);
    } else if hovered {
        let halo = dot + m.px(2.5);
        d.tint((c.0 - halo, c.1 - halo, c.0 + halo, c.1 + halo), halo, [0, 0, 0], 20);
    }
    if rgb[0] > 220 && rgb[1] > 220 && rgb[2] > 220 {
        d.tint((c.0 - dot, c.1 - dot, c.0 + dot, c.1 + dot), dot, BORDER, 255);
        d.tint((c.0 - dot + 1, c.1 - dot + 1, c.0 + dot - 1, c.1 + dot - 1), (dot - 1).max(1), rgb, 255);
    } else {
        d.tint((c.0 - dot, c.1 - dot, c.0 + dot, c.1 + dot), dot, rgb, 255);
    }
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
            action(ActionId::Undo).tooltip(is_en())
        ),
        Btn::Redo => format!(
            "{}  {}",
            profile.hint(ShotAction::Redo),
            action(ActionId::Redo).tooltip(is_en())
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
    let keys = app.config.toolbar_items();
    let font_count = app.config.shot_font_list().len();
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
        &keys,
        font_count,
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
        let keys: Vec<String> = clippin_core::config::TOOLBAR_ITEM_KEYS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        compute_layout(sel, work, w, h, scale, tool, 0, 3, popup, (0, 0), &keys, 5).expect("layout")
    }

    #[test]
    fn toolbar_fullscreen_keeps_primary_and_inside_work_area() {
        let work = (0, 0, 1920, 1040);
        let bar = layout_at((0, 0, 1920, 1080), work, 1920, 1080, 1.0, Tool::Move, None);
        assert_eq!(bar.outer.3 - bar.outer.1, 44, "主栏 44 DIP");
        assert!(bar.outer.0 >= 8 && bar.outer.2 <= 1920 - 8);
        assert!(bar.outer.1 >= 8 && bar.outer.3 <= 1040 - 8);
        // PixPin 风格分组主栏：包含形状/画笔/马赛克/更多分组与复制/关闭
        assert!(bar.items.iter().any(|(b, _)| matches!(b, Btn::Copy)));
        assert!(bar.items.iter().any(|(b, _)| matches!(b, Btn::Close)));
        assert!(bar.items.iter().any(|(b, _)| *b == Btn::Group(Group::Shapes)));
        assert!(bar.items.iter().any(|(b, _)| *b == Btn::Group(Group::Brushes)));
        assert!(bar.items.iter().any(|(b, _)| *b == Btn::Group(Group::Mosaic)));
        assert!(bar.items.iter().any(|(b, _)| *b == Btn::Group(Group::More)));
        assert!(bar.items.len() >= 14 && bar.items.len() <= 18);
        // 顺序：保存 → 关闭 → 复制（实心主按钮）→ 更多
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
        assert!(save.0 < close.0 && close.0 < copy.0);
    }

    #[test]
    fn toolbar_narrow_folds_secondary_but_never_copy_close_move() {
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
        assert!(row
            .items
            .iter()
            .any(|(b, _)| matches!(b, Btn::Opt(Opt::ValueEdit))));
        assert!(row
            .items
            .iter()
            .any(|(b, _)| matches!(b, Btn::Opt(Opt::Dec))));
        assert!(row
            .items
            .iter()
            .any(|(b, _)| matches!(b, Btn::Opt(Opt::Inc))));
        assert_eq!(
            row.items
                .iter()
                .filter(|(b, _)| matches!(b, Btn::Opt(Opt::Color(_))))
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
        // 弹层优先命中，不落到主条；且弹层打开时次级参数行必须隐藏，绝不重叠/残留
        let (_, prect, pitems) = bar.pop.as_ref().unwrap();
        assert!(prect.2 > prect.0);
        assert!(bar.opts.is_none(), "展开二级菜单时不得残留次级参数行");
        for (btn, r) in pitems {
            let center = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
            assert_eq!(bar.hit(center), Some(*btn));
        }
        // 收起弹层后次级参数行恢复可见且每个命中区 >= 32px
        let bar_opts = layout_at(
            (100, 100, 900, 600),
            (0, 0, 1280, 1024),
            1280,
            1024,
            1.0,
            Tool::Pen,
            None,
        );
        let row = bar_opts.opts.as_ref().unwrap();
        for (btn, r) in &row.items {
            let center = ((r.0 + r.2) / 2, (r.1 + r.3) / 2);
            assert_eq!(bar_opts.hit(center), Some(*btn));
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
        assert!(track.2 - track.0 >= 40, "滑杆命中区足够宽");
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
        assert_eq!(glass::FAMILY, clippin_ui_kit::ICON_FAMILY);
        assert_eq!(glass::BYTES, clippin_ui_kit::ICON_FONT);
        // 码位两端映射相同：工具栏 ico 别名来自 IconId
        assert_eq!(ico::GRIP, clippin_ui_kit::IconId::Grip.code());
        assert_eq!(
            clippin_ui_kit::IconId::from_code(ico::SQUARE),
            Some(clippin_ui_kit::IconId::Rect)
        );
        // 主按钮/关闭使用规范动作表图形，不混用字符星号
        assert!(Btn::Copy.tip().chars().next().is_some());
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
                clippin_ui_kit::ICON_FAMILY,
                "GDI face mismatch: {got:?}"
            );
        }
    }

    #[test]
    fn toolbar_opt_row_hides_colors_for_mosaic_spotlight_and_eraser() {
        let rect_opts = opt_slots(Tool::Rect).expect("矩形应显示参数行");
        assert!(
            rect_opts.iter().any(|(b, _)| matches!(b, Btn::Opt(Opt::Color(_)))),
            "矩形应包含颜色选择"
        );
        assert!(rect_opts.iter().any(|(b, _)| *b == Btn::Opt(Opt::ShapeStyleDrop)));
        assert!(rect_opts.iter().any(|(b, _)| *b == Btn::Opt(Opt::LineStyleDrop)));
        assert!(rect_opts.iter().any(|(b, _)| *b == Btn::Opt(Opt::ColorPalette)));

        let mosaic_opts = opt_slots(Tool::Mosaic).expect("马赛克应显示模式与强度行");
        assert!(
            !mosaic_opts
                .iter()
                .any(|(b, _)| matches!(b, Btn::Opt(Opt::Color(_)))),
            "切换到马赛克后绝不能显示颜色选择"
        );
        assert!(mosaic_opts.iter().any(|(b, _)| *b == Btn::Opt(Opt::MosaicPixel)));
        assert!(mosaic_opts.iter().any(|(b, _)| *b == Btn::Opt(Opt::MosaicBlur)));
        assert!(mosaic_opts.iter().any(|(b, _)| *b == Btn::Slider));

        let spot_opts = opt_slots(Tool::Spotlight).expect("聚光灯应显示形状与压暗行");
        assert!(
            !spot_opts
                .iter()
                .any(|(b, _)| matches!(b, Btn::Opt(Opt::Color(_)))),
            "聚光灯不显示颜色选择"
        );
        assert!(spot_opts.iter().any(|(b, _)| *b == Btn::Opt(Opt::SpotRect)));
        assert!(spot_opts.iter().any(|(b, _)| *b == Btn::Opt(Opt::SpotEllipse)));

        assert!(opt_slots(Tool::Eraser).is_none(), "橡皮擦不显示参数行");
        assert!(opt_slots(Tool::Move).is_none(), "移动选区不显示参数行");
        assert!(opt_slots(Tool::Picker).is_none(), "取色器不显示参数行");
    }

    #[test]
    fn toolbar_color_picker_never_overlaps_main_or_opt_bar() {
        let overlaps = |a: Rect, b: Rect| a.0 < b.2 && a.2 > b.0 && a.1 < b.3 && a.3 > b.1;
        let work = (0, 0, 1920, 1040);
        // 测试顶部、中部、底部及全屏四种选区位置：拾色器弹层绝不与主栏或次级栏重叠
        for sel in [
            (200, 40, 1000, 300),
            (200, 260, 1000, 620),
            (200, 660, 1000, 990),
            (0, 0, 1920, 1040),
        ] {
            let bar = layout_at(sel, work, 1920, 1080, 1.0, Tool::Pen, Some(Group::ColorPalette));
            let (_, pop_rect, _) = bar.pop.as_ref().expect("color picker popup");
            let opt_rect = bar.opts.as_ref().expect("opt row").outer;
            assert!(
                !overlaps(*pop_rect, bar.outer),
                "sel={sel:?}: 拾色器 {pop_rect:?} 与主工具栏 {:?} 重叠",
                bar.outer
            );
            assert!(
                !overlaps(*pop_rect, opt_rect),
                "sel={sel:?}: 拾色器 {pop_rect:?} 与次级栏 {opt_rect:?} 重叠"
            );
            assert!(pop_rect.0 >= 8 && pop_rect.2 <= 1920 - 8);
            assert!(pop_rect.1 >= 8 && pop_rect.3 <= 1040 - 8);
        }
    }
}
