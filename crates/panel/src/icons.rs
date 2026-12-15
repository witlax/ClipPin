//! 图标：Bootstrap Icons 1.13.1 的子集（MIT License，https://icons.getbootstrap.com）。
//!
//! 只打包面板真正用到的字形（27KB TTF，字形全在私用区 PUA），
//! 用 `include_bytes!` 嵌进 exe，不依赖系统装了什么字体。

#![allow(dead_code)]

use eframe::egui;

pub const BYTES: &[u8] = include_bytes!("../assets/icons.ttf");
pub const FAMILY: &str = "myco-icons";

// 顶栏 / 筛选 / 设置页导航 / 动作（码位以 Bootstrap Icons 官方 CSS 为准）
pub const CAMERA: char = '\u{f220}';
pub const GEAR: char = '\u{f3e5}';
pub const X_LG: char = '\u{f659}';
pub const ARROW_LEFT: char = '\u{f12f}';
pub const CHEVRON_RIGHT: char = '\u{f285}';
pub const GRID: char = '\u{f3fc}';
pub const FILE_TEXT: char = '\u{f3b9}';
pub const FOLDER: char = '\u{f3d7}';
pub const FOLDER_OPEN: char = '\u{f3d8}';
pub const PIN: char = '\u{f4eb}';
pub const SEARCH: char = '\u{f52a}';
pub const CLIPBOARD: char = '\u{f290}';
pub const IMAGE: char = '\u{f42a}';
pub const FILE_IMAGE: char = '\u{f36d}';
pub const FILE: char = '\u{f3c0}';
pub const KEYBOARD: char = '\u{f451}';
pub const DISPLAY: char = '\u{f302}';
pub const DATABASE: char = '\u{f8c4}';
pub const PALETTE: char = '\u{f4b1}';
pub const TOOLS: char = '\u{f5db}';
pub const CHECK2: char = '\u{f272}';
pub const CHECK_CIRCLE: char = '\u{f26b}';
pub const UNDO: char = '\u{f117}';
pub const RELOAD: char = '\u{f116}';
pub const TRASH: char = '\u{f5de}';
pub const RECORD: char = '\u{f518}';
pub const SUN: char = '\u{f5a2}';
pub const MOON: char = '\u{f497}';
pub const HALF: char = '\u{f288}';
pub const WARN: char = '\u{f33b}';
pub const INFO: char = '\u{f431}';
pub const POWER: char = '\u{f4ff}';
pub const SCISSORS: char = '\u{f528}';
pub const CROP: char = '\u{f2dd}';
pub const FULLSCREEN: char = '\u{f3df}';
pub const EYEDROPPER: char = '\u{f342}';
pub const HIGHLIGHTER: char = '\u{f7f8}';
pub const TYPE: char = '\u{f5f7}';
pub const NUMBERING: char = '\u{f797}';
pub const MOUSE: char = '\u{f499}';
pub const MOUSE2: char = '\u{f49b}';
pub const CURSOR_TEXT: char = '\u{f2e2}';
pub const ARROW_DOWN_UP: char = '\u{f127}';
pub const WINDOW: char = '\u{f620}';
pub const BOUNDING_BOX: char = '\u{f1b6}';
pub const ZOOM_IN: char = '\u{f62c}';
pub const SAVE: char = '\u{f525}';
pub const DOWNLOAD: char = '\u{f30a}';
pub const PENCIL: char = '\u{f4cb}';
pub const SLIDERS: char = '\u{f56b}';
pub const COLLECTION: char = '\u{f2cc}';
pub const COLLECTION_PLAY: char = '\u{f2cb}';
pub const CLOCK_HISTORY: char = '\u{f292}';
pub const PLUS: char = '\u{f4fe}';
pub const DASH: char = '\u{f2ea}';
pub const COPY: char = '\u{f759}';
pub const THREE_DOTS: char = '\u{f5d4}';
pub const BOX_ARROW_UP_RIGHT: char = '\u{f1c5}';
pub const GRID_3X3: char = '\u{f3f9}';
pub const STARS: char = '\u{f589}';
pub const TRANSLATE: char = '\u{f658}';
pub const TAGS: char = '\u{f5b2}';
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

/// 只有图标的方形按钮；`tip` 是悬停提示（也照顾看不清图标的人）。
pub fn icon_button(ui: &mut egui::Ui, ch: char, tip: &str) -> egui::Response {
    let size = current_size(ui);
    let (w, h) = (size + 12.0, size + 6.0);
    // 平时完全不铺底色（跟左边那排筛选图标一致），指针压上去才浮一层淡白
    let rect = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(w, h));
    let hot = ui
        .ctx()
        .pointer_hover_pos()
        .map_or(false, |q| rect.contains(q));
    let fill = if hot {
        egui::Color32::from_white_alpha(26)
    } else {
        egui::Color32::TRANSPARENT
    };
    let button = egui::Button::new(glyph(ch, size))
        .fill(fill)
        .stroke(egui::Stroke::NONE)
        .min_size(egui::vec2(w, h));
    ui.add(button).on_hover_text(tip)
}

/// 图标 + 文字的按钮。
pub fn text_button(ui: &mut egui::Ui, ch: char, text: &str, tip: &str) -> egui::Response {
    let size = current_size(ui);
    ui.add(egui::Button::new(job(ch, text, size)))
        .on_hover_text(tip)
}

