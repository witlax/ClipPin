//! 图标：统一走 `clippin-ui-kit` 的嵌入式 `ClipPin Icons` 字体。
//!
//! 同一动作在所有界面共用同一个 [`IconId`]，这里保留旧常量名只是为了让
//! 面板各处调用点先迁移过来；新代码请直接使用 `clippin_ui_kit::action`。

#![allow(dead_code)]

use eframe::egui;
use clippin_ui_kit::{IconId, ICON_FONT};

pub const BYTES: &[u8] = ICON_FONT;
pub const FAMILY: &str = clippin_ui_kit::ICON_FAMILY;

pub const CAMERA: char = IconId::Camera.code();
pub const GEAR: char = IconId::Settings.code();
pub const X_LG: char = IconId::Close.code();
pub const ARROW_LEFT: char = IconId::ArrowLeft.code();
pub const CHEVRON_RIGHT: char = IconId::ChevronRight.code();
pub const GRID: char = IconId::Layout.code();
pub const FILE_TEXT: char = IconId::Text.code();
pub const FOLDER: char = IconId::Files.code();
pub const FOLDER_OPEN: char = IconId::FolderOpen.code();
pub const PIN: char = IconId::Pin.code();
pub const SEARCH: char = IconId::Search.code();
pub const CLIPBOARD: char = IconId::Paste.code();
pub const IMAGE: char = IconId::Image.code();
pub const FILE_IMAGE: char = IconId::Image.code();
pub const FILE: char = IconId::Files.code();
pub const KEYBOARD: char = IconId::Keyboard.code();
pub const DISPLAY: char = IconId::Display.code();
pub const DATABASE: char = IconId::Database.code();
pub const PALETTE: char = IconId::Palette.code();
pub const TOOLS: char = IconId::Tools.code();
pub const CHECK2: char = IconId::Check.code();
pub const CHECK_CIRCLE: char = IconId::CheckCircle.code();
pub const UNDO: char = IconId::Undo.code();
pub const RELOAD: char = IconId::Reload.code();
pub const TRASH: char = IconId::Delete.code();
pub const RECORD: char = IconId::Record.code();
pub const SUN: char = IconId::Sun.code();
pub const MOON: char = IconId::Moon.code();
pub const HALF: char = IconId::Half.code();
pub const WARN: char = IconId::Warn.code();
pub const INFO: char = IconId::Info.code();
pub const POWER: char = IconId::Power.code();
pub const SCISSORS: char = IconId::Scissors.code();
pub const CROP: char = IconId::Crop.code();
pub const FULLSCREEN: char = IconId::Fullscreen.code();
pub const EYEDROPPER: char = IconId::Picker.code();
pub const HIGHLIGHTER: char = IconId::Highlight.code();
pub const TYPE: char = IconId::Text.code();
pub const NUMBERING: char = IconId::Number.code();
pub const MOUSE: char = IconId::Mouse.code();
pub const MOUSE2: char = IconId::Mouse.code();
pub const CURSOR_TEXT: char = IconId::TextCursor.code();
pub const ARROW_DOWN_UP: char = IconId::ArrowDownUp.code();
pub const WINDOW: char = IconId::Window.code();
pub const BOUNDING_BOX: char = IconId::BoundingBox.code();
pub const ZOOM_IN: char = IconId::ZoomIn.code();
pub const SAVE: char = IconId::Save.code();
pub const DOWNLOAD: char = IconId::Download.code();
pub const PENCIL: char = IconId::Pen.code();
pub const SLIDERS: char = IconId::Settings.code();
pub const COLLECTION: char = IconId::StarOutline.code();
pub const COLLECTION_PLAY: char = IconId::Star.code();
pub const CLOCK_HISTORY: char = IconId::Clock.code();
pub const PLUS: char = IconId::Plus.code();
pub const DASH: char = IconId::Minus.code();
pub const COPY: char = IconId::Copy.code();
pub const THREE_DOTS: char = IconId::More.code();
pub const BOX_ARROW_UP_RIGHT: char = IconId::ArrowUpRight.code();
pub const GRID_3X3: char = IconId::Mosaic.code();
pub const STARS: char = IconId::Smile.code();
pub const TRANSLATE: char = IconId::Translate.code();
pub const TAGS: char = IconId::Tag.code();
/// 按钮/正文用的字号（跟随面板字号设置）。
pub fn current_size(ui: &egui::Ui) -> f32 {
    ui.style()
        .text_styles
        .get(&egui::TextStyle::Button)
        .map(|font| font.size)
        .unwrap_or(14.0)
}

pub fn font(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name(FAMILY.into()))
}

/// 中文粗体（设置页与面板标题、选中项用，由 `install_fonts` 注册的雅黑粗体）。
pub fn bold_font(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("bold".into()))
}

pub fn bold_text(text: &str, size: f32, color: egui::Color32) -> egui::RichText {
    egui::RichText::new(text).font(bold_font(size)).color(color)
}

/// 「图标 + 文字」，两段用不同字体，颜色交给控件决定。
pub fn job(ch: char, text: &str, size: f32) -> egui::text::LayoutJob {
    colored_job(ch, text, size, egui::Color32::PLACEHOLDER)
}

/// 同上，但指定颜色（状态提示这种要红/绿的场合）。
pub fn colored_job(ch: char, text: &str, size: f32, color: egui::Color32) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let mut job = LayoutJob::default();
    let base = TextFormat {
        font_id: font(size),
        color,
        ..Default::default()
    };
    job.append(&ch.to_string(), 0.0, base);
    if !text.is_empty() {
        job.append(
            " ",
            3.0,
            TextFormat {
                font_id: egui::FontId::proportional(size),
                color,
                ..Default::default()
            },
        );
        job.append(
            text,
            0.0,
            TextFormat {
                font_id: egui::FontId::proportional(size),
                color,
                ..Default::default()
            },
        );
    }
    job
}

pub fn glyph(ch: char, size: f32) -> egui::RichText {
    egui::RichText::new(ch.to_string()).font(font(size))
}

/// 只有图标的方形按钮（32 DIP 命中区、20 DIP 图标，透明底、悬停浅底）。
pub fn icon_button(ui: &mut egui::Ui, ch: char, tip: &str) -> egui::Response {
    use clippin_ui_kit::Metrics;
    let p = crate::theme::current(ui);
    let side = Metrics::HIT_MIN;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::click());
    let hot = response.hovered();
    if hot {
        ui.painter().rect_filled(rect.shrink(2.0), 8.0, p.hover);
    }
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        ch.to_string(),
        font(Metrics::ICON),
        if hot { p.accent } else { p.text },
    );
    response.on_hover_text(tip)
}

/// 图标 + 文字的按钮。
pub fn text_button(ui: &mut egui::Ui, ch: char, text: &str, tip: &str) -> egui::Response {
    let size = current_size(ui);
    ui.add(egui::Button::new(job(ch, text, size)))
        .on_hover_text(tip)
}
