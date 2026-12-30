#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 截图保存对话框（PixPin 风格）：左边预览，右边选路径 / 文件名 / 格式 /
//! 尺寸缩放 / 质量，实时预估文件大小。
//!
//! 由覆盖层在按下「保存」时拉起：`clippin-save <源PNG> --out <结果文件>`。
//! 用户点保存就把结果路径写进 `--out` 指定的文件再退出，
//! 取消就直接退出、不写文件，父进程据此判断有没有真的保存。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use clippin_capture::dib::Dib;
use clippin_capture::screen::{load_png, save_image, Frame};
use clippin_core::config::Config;
use clippin_core::i18n::{self, is_en, tr};

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, SetStretchBltMode, StretchBlt, HALFTONE, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

use clippin_ui_kit::{action, ActionId, IconId, Role, Theme};

#[derive(Clone, Copy)]
struct SaveColors {
    bg: egui::Color32,
    card: egui::Color32,
    line: egui::Color32,
    text: egui::Color32,
    dim: egui::Color32,
    accent: egui::Color32,
    danger: egui::Color32,
    cancel_bg: egui::Color32,
    on_accent: egui::Color32,
    field_bg: egui::Color32,
    field_line: egui::Color32,
    stage_bg: egui::Color32,
    dark: bool,
}

impl SaveColors {
    fn from_theme(theme: Theme, custom_accent: Option<[u8; 3]>) -> Self {
        let c = |r: Role| {
            let [r, g, b] = r.rgb(theme);
            egui::Color32::from_rgb(r, g, b)
        };
        let dark = theme == Theme::Dark;
        let accent = custom_accent
            .map(|[r, g, b]| egui::Color32::from_rgb(r, g, b))
            .unwrap_or_else(|| c(Role::Accent));
        let accent_luma = (0.299 * accent.r() as f32 + 0.587 * accent.g() as f32 + 0.114 * accent.b() as f32) / 255.0;
        Self {
            bg: c(Role::Base),
            card: c(Role::Surface),
            line: c(Role::Border),
            text: c(Role::TextPrimary),
            dim: c(Role::TextSecondary),
            accent,
            danger: c(Role::Danger),
            cancel_bg: if dark {
                egui::Color32::from_rgb(44, 52, 66)
            } else {
                egui::Color32::from_rgb(241, 245, 249)
            },
            on_accent: if accent_luma > 0.62 {
                egui::Color32::from_rgb(16, 24, 36)
            } else {
                egui::Color32::WHITE
            },
            field_bg: if dark {
                egui::Color32::from_rgb(22, 30, 44)
            } else {
                egui::Color32::from_rgb(248, 250, 252)
            },
            field_line: if dark {
                egui::Color32::from_rgb(56, 68, 88)
            } else {
                egui::Color32::from_rgb(203, 213, 225)
            },
            stage_bg: if dark {
                egui::Color32::from_rgb(18, 24, 36)
            } else {
                egui::Color32::from_rgb(243, 246, 250)
            },
            dark,
        }
    }
}

const W: f32 = 960.0;
const H: f32 = 600.0;

/// 这台机器上 winit 建出来的窗口是「按 1.0 物理像素」给的，
/// 而 egui 又按显示器 DPI 放大 1.25 倍绘制，两边对不上就会右侧溢出。
/// 所以统一按系统 DPI 自己缩放：窗口开成 960*k 物理、ppp 锁 1、字号乘 k。
static SCALE: std::sync::OnceLock<f32> = std::sync::OnceLock::new();

fn k() -> f32 {
    *SCALE.get().unwrap_or(&1.0)
}

/// 按 DPI 缩放后的尺寸，所有硬编码的像素值都过一遍它。
fn sc(v: f32) -> f32 {
    v * k()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fmt {
    Png,
    Jpg,
    Bmp,
}

impl Fmt {
    fn ext(self) -> &'static str {
        match self {
            Fmt::Png => "png",
            Fmt::Jpg => "jpg",
            Fmt::Bmp => "bmp",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Fmt::Png => tr("PNG（无损）", "PNG (Lossless)"),
            Fmt::Jpg => tr("JPG（有损，体积小）", "JPG (Smaller size)"),
            Fmt::Bmp => tr("BMP（无压缩）", "BMP (Uncompressed)"),
        }
    }
    fn from_ext(s: &str) -> Fmt {
        match s.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => Fmt::Jpg,
            "bmp" => Fmt::Bmp,
            _ => Fmt::Png,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Pixels,
    Percent,
}

struct SaveApp {
    frame: Frame,
    colors: SaveColors,
    thumb: Option<egui::TextureHandle>,
    dir: String,
    name: String,
    fmt: Fmt,
    mode: Mode,
    px_w: u32,
    px_h: u32,
    percent: f32,
    keep_ratio: bool,
    quality: i32,
    est: Option<usize>,
    est_key: String,
    err: Option<String>,
    out_file: Option<PathBuf>,
    sized: bool,
}

impl SaveApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        frame: Frame,
        config: &Config,
        out: Option<PathBuf>,
        colors: SaveColors,
    ) -> Self {
        install_fonts(&cc.egui_ctx);
        style(&cc.egui_ctx, colors);

        // 默认文件名 / 目录沿用设置里的命名模板
        let sample = config.next_save_path(frame.width, frame.height);
        let dir = sample
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| config.save_dir().to_string_lossy().into_owned());
        let name = sample
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "clippin".to_owned());

        let thumb = make_thumb(&cc.egui_ctx, &frame, 1400);

        SaveApp {
            px_w: frame.width,
            px_h: frame.height,
            frame,
            colors,
            thumb,
            dir,
            name,
            fmt: Fmt::from_ext(&config.image_format),
            mode: Mode::Pixels,
            percent: 100.0,
            keep_ratio: true,
            quality: config.jpg_quality as i32,
            est: None,
            est_key: String::new(),
            err: None,
            out_file: out,
            sized: false,
        }
    }

    fn target_size(&self) -> (u32, u32) {
        let (w, h) = if self.mode == Mode::Percent {
            let k = (self.percent / 100.0).clamp(0.05, 4.0);
            (
                (self.frame.width as f32 * k).round() as i32,
                (self.frame.height as f32 * k).round() as i32,
            )
        } else {
            (self.px_w as i32, self.px_h as i32)
        };
        (w.clamp(1, 20000) as u32, h.clamp(1, 20000) as u32)
    }

    fn out_path(&self) -> PathBuf {
        let name = sanitize(&self.name);
        PathBuf::from(self.dir.trim()).join(format!("{name}.{}", self.fmt.ext()))
    }

    fn render_frame(&self) -> Result<Frame> {
        let (w, h) = self.target_size();
        resize(&self.frame, w, h)
    }

    /// 预估大小：只在参数停下来之后算一次，避免拖滑块时每帧编码。
    fn refresh_estimate(&mut self, ctx: &egui::Context) {
        let (w, h) = self.target_size();
        let key = format!("{w}x{h}/{}/{}", self.fmt.ext(), self.quality);
        if key == self.est_key {
            return;
        }
        if ctx.input(|i| i.pointer.any_down()) {
            return; // 手还没松，等松了再编码
        }
        self.est_key = key;
        self.est = match self.render_frame() {
            Ok(frame) => encode_size(&frame, self.fmt, self.quality).ok(),
            Err(_) => None,
        };
    }

    fn commit(&mut self, ctx: &egui::Context) {
        let frame = match self.render_frame() {
            Ok(f) => f,
            Err(err) => {
                self.err = Some(format!("缩放失败: {err}"));
                return;
            }
        };
        let path = unique_path(&self.out_path());
        let path_str = path.to_string_lossy().into_owned();
        match save_image(
            &frame,
            &path_str,
            self.fmt.ext(),
            self.quality.clamp(1, 100) as u8,
        ) {
            Ok(()) => {
                if let Some(out) = &self.out_file {
                    let _ = std::fs::write(out, path_str.as_bytes());
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(err) => self.err = Some(format!("保存失败: {err}")),
        }
    }
}

impl eframe::App for SaveApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        let [r, g, b, _] = self.colors.bg.to_array();
        [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let c = self.colors;
        if !self.sized {
            // egui 的 ppp 被锁成 1 之后，逻辑尺寸 = 物理尺寸，
            // 所以这里按显示器缩放一次性把窗口和字号都放大。
            self.sized = true;
            let native = ctx
                .input(|i| i.viewport().native_pixels_per_point)
                .unwrap_or(1.0)
                .clamp(1.0, 3.0);
            if native > 1.05 {
                let _ = SCALE.set(native);
                style(&ctx, c);
                let (w, h) = (W * native, H * native);
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
                let pos = near_cursor(w, h);
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                    pos[0], pos[1],
                )));
                ctx.request_repaint();
            }
        }
        let full = ui.max_rect();
        if std::env::var_os("CLIPPIN_SAVE_DEBUG").is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
                "ppp={:.3} native={:?} rect={:.0}x{:.0}",
                ctx.pixels_per_point(),
                ctx.input(|i| i.viewport().native_pixels_per_point),
                full.width(),
                full.height()
            )));
        }
        ui.painter().rect_filled(full, egui::CornerRadius::ZERO, c.bg);

        let head = egui::Rect::from_min_size(full.min, egui::vec2(full.width(), sc(44.0)));
        self.header(ui, &ctx, head);

        let pad = sc(14.0);
        let foot = sc(52.0);
        let body =
            egui::Rect::from_min_max(egui::pos2(full.left(), head.bottom()), full.right_bottom());
        let preview_w = (body.width() * 0.56).max(220.0);
        let card_h = (body.height() - foot - pad).max(120.0);

        let left = egui::Rect::from_min_size(
            egui::pos2(body.left() + pad, body.top() + pad * 0.5),
            egui::vec2(preview_w - pad * 1.5, card_h),
        );
        let right = egui::Rect::from_min_size(
            egui::pos2(left.right() + pad, left.top()),
            egui::vec2(body.right() - pad - (left.right() + pad), card_h),
        );

        ui.painter()
            .rect_filled(left, egui::CornerRadius::same(sc(8.0) as u8), c.card);
        ui.painter().rect_stroke(
            left,
            egui::CornerRadius::same(sc(8.0) as u8),
            egui::Stroke::new(1.0, c.line),
            egui::StrokeKind::Inside,
        );
        ui.painter()
            .rect_filled(right, egui::CornerRadius::same(sc(8.0) as u8), c.card);
        ui.painter().rect_stroke(
            right,
            egui::CornerRadius::same(sc(8.0) as u8),
            egui::Stroke::new(1.0, c.line),
            egui::StrokeKind::Inside,
        );

        self.preview(ui, left);
        self.panel(ui, &ctx, right);

        // 底部按钮：靠右（含悬停反馈）
        let by = body.bottom() - foot + sc(6.0);
        let save = egui::Rect::from_min_size(
            egui::pos2(body.right() - pad - sc(102.0), by),
            egui::vec2(sc(102.0), sc(34.0)),
        );
        let cancel = egui::Rect::from_min_size(
            egui::pos2(save.left() - sc(8.0) - sc(84.0), by),
            egui::vec2(sc(84.0), sc(34.0)),
        );
        let save_hot = ui.rect_contains_pointer(save);
        let cancel_hot = ui.rect_contains_pointer(cancel);
        let p = ui.painter();
        p.rect_filled(
            cancel,
            egui::CornerRadius::same(sc(7.0) as u8),
            if cancel_hot {
                c.cancel_bg.gamma_multiply(0.92)
            } else {
                c.cancel_bg
            },
        );
        p.rect_stroke(
            cancel,
            egui::CornerRadius::same(sc(7.0) as u8),
            egui::Stroke::new(1.0, c.line),
            egui::StrokeKind::Inside,
        );
        p.text(
            cancel.center(),
            egui::Align2::CENTER_CENTER,
            tr("取消", "Cancel"),
            egui::FontId::proportional(sc(13.0)),
            c.text,
        );
        p.rect_filled(
            save,
            egui::CornerRadius::same(sc(7.0) as u8),
            if save_hot {
                c.accent.gamma_multiply(0.90)
            } else {
                c.accent
            },
        );
        // 共享 Fluent Save 字形 + 文字
        p.text(
            egui::pos2(save.center().x - sc(16.0), save.center().y),
            egui::Align2::CENTER_CENTER,
            action(ActionId::SaveAs).icon.code().to_string(),
            egui::FontId::new(
                sc(15.0),
                egui::FontFamily::Name(clippin_ui_kit::ICON_FAMILY.into()),
            ),
            c.on_accent,
        );
        p.text(
            save.center() + egui::vec2(sc(9.0), 0.0),
            egui::Align2::CENTER_CENTER,
            tr("保存", "Save"),
            egui::FontId::proportional(sc(13.0)),
            c.on_accent,
        );
        if save_hot && ui.input(|i| i.pointer.primary_clicked()) {
            self.commit(&ctx);
        }
        if cancel_hot && ui.input(|i| i.pointer.primary_clicked()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            self.commit(&ctx);
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        self.refresh_estimate(&ctx);
    }
}

impl SaveApp {
    fn header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, rect: egui::Rect) {
        let c = self.colors;
        let resp = ui.interact(
            rect,
            ui.scope_id().with("hdr"),
            egui::Sense::click_and_drag(),
        );
        if resp.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let p = ui.painter();
        p.rect_filled(rect, egui::CornerRadius::ZERO, c.card);
        p.text(
            egui::pos2(rect.left() + sc(18.0), rect.center().y),
            egui::Align2::LEFT_CENTER,
            IconId::Save.code().to_string(),
            egui::FontId::new(
                sc(17.0),
                egui::FontFamily::Name(clippin_ui_kit::ICON_FAMILY.into()),
            ),
            c.accent,
        );
        p.text(
            egui::pos2(rect.left() + sc(40.0), rect.center().y),
            egui::Align2::LEFT_CENTER,
            tr("保存图像", "Save Image"),
            egui::FontId::proportional(sc(15.0)),
            c.text,
        );
        let close = egui::Rect::from_min_size(
            rect.right_top() + egui::vec2(sc(-38.0), sc(6.0)),
            egui::vec2(sc(30.0), sc(28.0)),
        );
        let hover = ui.rect_contains_pointer(close);
        if hover {
            p.rect_filled(
                close,
                egui::CornerRadius::same(sc(6.0) as u8),
                c.danger,
            );
        }
        // 关闭：统一使用共享动作表的 Close 字形
        let col = if hover { egui::Color32::WHITE } else { c.dim };
        p.text(
            close.center(),
            egui::Align2::CENTER_CENTER,
            action(ActionId::Close).icon.code().to_string(),
            egui::FontId::new(
                sc(14.0),
                egui::FontFamily::Name(clippin_ui_kit::ICON_FAMILY.into()),
            ),
            col,
        );
        if hover && ui.input(|i| i.pointer.primary_clicked()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        p.rect_filled(
            egui::Rect::from_min_size(rect.left_bottom(), egui::vec2(rect.width(), 1.0)),
            egui::CornerRadius::ZERO,
            c.line,
        );
    }

    fn preview(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let c = self.colors;
        let stage = egui::Rect::from_min_max(
            rect.left_top() + egui::vec2(sc(10.0), sc(10.0)),
            rect.right_bottom() - egui::vec2(sc(10.0), sc(34.0)),
        );
        ui.painter()
            .rect_filled(stage, egui::CornerRadius::same(sc(7.0) as u8), c.stage_bg);
        ui.painter().rect_stroke(
            stage,
            egui::CornerRadius::same(sc(7.0) as u8),
            egui::Stroke::new(1.0, c.line),
            egui::StrokeKind::Inside,
        );
        let inner = stage.shrink(sc(10.0));
        let thumb = self.thumb.clone();
        let native = egui::vec2(self.frame.width as f32, self.frame.height as f32);
        if let Some(tex) = thumb {
            let k = (inner.width() / native.x.max(1.0))
                .min(inner.height() / native.y.max(1.0))
                .min(1.0);
            let dst = egui::Rect::from_center_size(inner.center(), native * k);
            ui.painter().with_clip_rect(inner).image(
                tex.id(),
                dst,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
            ui.painter().rect_stroke(
                dst,
                egui::CornerRadius::same(2),
                egui::Stroke::new(1.0, c.line),
                egui::StrokeKind::Outside,
            );
        }
        let (w0, h0) = (self.frame.width, self.frame.height);
        let pill = egui::Rect::from_min_size(
            egui::pos2(rect.left() + sc(12.0), rect.bottom() - sc(27.0)),
            egui::vec2(sc(128.0), sc(20.0)),
        );
        ui.painter()
            .rect_filled(pill, egui::CornerRadius::same(sc(5.0) as u8), c.field_bg);
        ui.painter().rect_stroke(
            pill,
            egui::CornerRadius::same(sc(5.0) as u8),
            egui::Stroke::new(1.0, c.line),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            pill.center(),
            egui::Align2::CENTER_CENTER,
            if is_en() {
                format!("Source {w0} × {h0}")
            } else {
                format!("原图 {w0} × {h0}")
            },
            egui::FontId::proportional(sc(11.0)),
            c.dim,
        );
    }

    fn panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, rect: egui::Rect) {
        let c = self.colors;
        let inner = rect.shrink2(egui::vec2(sc(16.0), sc(12.0)));
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::top_down(egui::Align::LEFT)),
            |ui| {
                ui.set_min_width(inner.width());
                label(ui, tr("保存位置", "Save Location"), c.dim);
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [ui.available_width() - sc(82.0), sc(26.0)],
                        egui::TextEdit::singleline(&mut self.dir)
                            .hint_text(tr("选择文件夹", "Choose folder")),
                    );
                    let bw = sc(76.0);
                    let mut job = egui::text::LayoutJob::default();
                    job.append(
                        &IconId::FolderOpen.code().to_string(),
                        0.0,
                        egui::text::TextFormat {
                            font_id: egui::FontId::new(
                                sc(13.0),
                                egui::FontFamily::Name(clippin_ui_kit::ICON_FAMILY.into()),
                            ),
                            color: c.text,
                            ..Default::default()
                        },
                    );
                    job.append(
                        tr(" 浏览", " Browse"),
                        0.0,
                        egui::text::TextFormat {
                            font_id: egui::FontId::proportional(sc(12.0)),
                            color: c.text,
                            ..Default::default()
                        },
                    );
                    let resp = ui.add_sized([bw, sc(26.0)], egui::Button::new(job));
                    if resp.clicked() {
                        if let Some(dir) = clippin_core::shell::pick_folder(
                            clippin_core::shell::foreground_window(),
                            tr("选择保存文件夹", "Choose Save Folder"),
                        ) {
                            self.dir = dir.to_string_lossy().into_owned();
                        }
                    }
                });

                ui.add_space(8.0);
                label(ui, tr("文件名", "File Name"), c.dim);
                ui.add_sized(
                    [ui.available_width(), sc(26.0)],
                    egui::TextEdit::singleline(&mut self.name),
                );

                ui.add_space(10.0);
                label(ui, tr("图像格式", "Format"), c.dim);
                ui.add_space(2.0);
                egui::Frame::new()
                    .fill(c.bg)
                    .stroke(egui::Stroke::new(1.0, c.line))
                    .corner_radius(egui::CornerRadius::same(sc(7.0) as u8))
                    .inner_margin(egui::Margin::same(3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            for (f, short) in [
                                (Fmt::Png, tr("PNG 无损", "PNG Lossless")),
                                (Fmt::Jpg, tr("JPG 轻量", "JPG Light")),
                                (Fmt::Bmp, tr("BMP 原图", "BMP Raw")),
                            ] {
                                let on = self.fmt == f;
                                let btn = egui::Button::new(
                                    egui::RichText::new(short)
                                        .size(sc(12.0))
                                        .color(if on { c.accent } else { c.dim }),
                                )
                                .fill(if on {
                                    c.accent.gamma_multiply(0.14)
                                } else {
                                    egui::Color32::TRANSPARENT
                                })
                                .stroke(if on {
                                    egui::Stroke::new(1.0, c.accent.gamma_multiply(0.45))
                                } else {
                                    egui::Stroke::NONE
                                })
                                .corner_radius(egui::CornerRadius::same(sc(5.0) as u8));
                                if ui.add(btn).on_hover_text(f.label()).clicked() {
                                    self.fmt = f;
                                }
                            }
                        });
                    });

                ui.add_space(10.0);
                label(ui, tr("调整大小", "Resize"), c.dim);
                ui.add_space(2.0);
                egui::Frame::new()
                    .fill(c.bg)
                    .stroke(egui::Stroke::new(1.0, c.line))
                    .corner_radius(egui::CornerRadius::same(sc(7.0) as u8))
                    .inner_margin(egui::Margin::same(3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            for (m, lbl) in [
                                (Mode::Pixels, tr("按像素", "By Pixels")),
                                (Mode::Percent, tr("按百分比", "By Percent")),
                            ] {
                                let on = self.mode == m;
                                let btn = egui::Button::new(
                                    egui::RichText::new(lbl)
                                        .size(sc(12.0))
                                        .color(if on { c.accent } else { c.dim }),
                                )
                                .fill(if on {
                                    c.accent.gamma_multiply(0.14)
                                } else {
                                    egui::Color32::TRANSPARENT
                                })
                                .stroke(if on {
                                    egui::Stroke::new(1.0, c.accent.gamma_multiply(0.45))
                                } else {
                                    egui::Stroke::NONE
                                })
                                .corner_radius(egui::CornerRadius::same(sc(5.0) as u8));
                                if ui.add(btn).clicked() {
                                    self.mode = m;
                                }
                            }
                        });
                    });
                ui.add_space(2.0);
                if self.mode == Mode::Pixels {
                    let old_w = self.px_w;
                    let old_h = self.px_h;
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [sc(88.0), sc(26.0)],
                            egui::DragValue::new(&mut self.px_w).range(1..=20000),
                        );
                        ui.label("×");
                        ui.add_sized(
                            [sc(88.0), sc(26.0)],
                            egui::DragValue::new(&mut self.px_h).range(1..=20000),
                        );
                        ui.checkbox(&mut self.keep_ratio, tr("锁定比例", "Lock Aspect"));
                    });
                    if self.keep_ratio {
                        let ratio = self.frame.width as f32 / self.frame.height as f32;
                        if self.px_w != old_w {
                            self.px_h =
                                ((self.px_w as f32 / ratio).round() as i32).clamp(1, 20000) as u32;
                        } else if self.px_h != old_h {
                            self.px_w =
                                ((self.px_h as f32 * ratio).round() as i32).clamp(1, 20000) as u32;
                        }
                    }
                } else {
                    egui::Frame::new()
                        .fill(c.bg)
                        .stroke(egui::Stroke::new(1.0, c.line))
                        .corner_radius(egui::CornerRadius::same(sc(7.0) as u8))
                        .inner_margin(egui::Margin::same(2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                if ui
                                    .add_sized([sc(26.0), sc(24.0)], egui::Button::new("−"))
                                    .clicked()
                                {
                                    self.percent = (self.percent - 5.0).clamp(10.0, 200.0);
                                }
                                ui.add_sized(
                                    [sc(74.0), sc(24.0)],
                                    egui::DragValue::new(&mut self.percent)
                                        .range(10.0..=200.0)
                                        .speed(1.0)
                                        .fixed_decimals(0)
                                        .suffix(" %"),
                                );
                                if ui
                                    .add_sized([sc(26.0), sc(24.0)], egui::Button::new("+"))
                                    .clicked()
                                {
                                    self.percent = (self.percent + 5.0).clamp(10.0, 200.0);
                                }
                            });
                        });
                }

                if self.fmt == Fmt::Jpg {
                    ui.add_space(6.0);
                    label(ui, tr("图像质量", "Quality"), c.dim);
                    egui::Frame::new()
                        .fill(c.bg)
                        .stroke(egui::Stroke::new(1.0, c.line))
                        .corner_radius(egui::CornerRadius::same(sc(7.0) as u8))
                        .inner_margin(egui::Margin::same(2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                if ui
                                    .add_sized([sc(26.0), sc(24.0)], egui::Button::new("−"))
                                    .clicked()
                                {
                                    self.quality = (self.quality - 2).clamp(30, 100);
                                }
                                ui.add_sized(
                                    [sc(74.0), sc(24.0)],
                                    egui::DragValue::new(&mut self.quality)
                                        .range(30..=100)
                                        .speed(1.0)
                                        .suffix(" %"),
                                );
                                if ui
                                    .add_sized([sc(26.0), sc(24.0)], egui::Button::new("+"))
                                    .clicked()
                                {
                                    self.quality = (self.quality + 2).clamp(30, 100);
                                }
                            });
                        });
                }

                ui.add_space(12.0);
                let (tw, th) = self.target_size();
                let est = match self.est {
                    Some(n) => human_size(n),
                    None => tr("计算中…", "Calculating…").to_owned(),
                };
                egui::Frame::new()
                    .fill(c.bg)
                    .stroke(egui::Stroke::new(1.0, c.line))
                    .corner_radius(egui::CornerRadius::same(sc(8.0) as u8))
                    .inner_margin(egui::Margin::symmetric(sc(10.0) as i8, sc(7.0) as i8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(
                            egui::RichText::new(if is_en() {
                                format!("Output {tw} × {th}  ·  Est. {est}")
                            } else {
                                format!("输出 {tw} × {th}  ·  预估 {est}")
                            })
                            .color(c.text)
                            .size(sc(12.0)),
                        );
                    });
                if let Some(err) = &self.err {
                    ui.label(
                        egui::RichText::new(err)
                            .color(c.danger)
                            .size(sc(12.0)),
                    );
                }
                let _ = ctx;
            },
        );
    }
}

fn label(ui: &mut egui::Ui, text: &str, dim: egui::Color32) {
    ui.label(egui::RichText::new(text).color(dim).size(sc(11.5)));
}

fn human_size(n: usize) -> String {
    if n >= 1024 * 1024 {
        format!("{:.2} MB", n as f64 / (1024.0 * 1024.0))
    } else if n >= 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        clippin_ui_kit::ICON_FAMILY.to_owned(),
        Arc::new(egui::FontData::from_static(clippin_ui_kit::ICON_FONT)),
    );
    fonts.families.insert(
        egui::FontFamily::Name(clippin_ui_kit::ICON_FAMILY.into()),
        vec![clippin_ui_kit::ICON_FAMILY.to_owned()],
    );
    let candidates = [
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\msyhbd.ttc",
        "C:\\Windows\\Fonts\\simhei.ttf",
        "C:\\Windows\\Fonts\\simsun.ttc",
    ];
    if let Some(bytes) = candidates.iter().find_map(|p| std::fs::read(p).ok()) {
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
    }
    ctx.set_fonts(fonts);
}

fn style(ctx: &egui::Context, c: SaveColors) {
    // 窗口按物理像素开，渲染也按 1:1，避免二次放大
    ctx.set_pixels_per_point(1.0);
    let mut visuals = if c.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = c.bg;
    visuals.window_fill = c.card;
    visuals.extreme_bg_color = c.field_bg;
    visuals.faint_bg_color = c.stage_bg;
    visuals.override_text_color = Some(c.text);
    visuals.selection.bg_fill = c.accent.gamma_multiply(0.22);
    visuals.selection.stroke = egui::Stroke::new(1.5, c.accent);
    visuals.widgets.inactive.bg_fill = c.field_bg;
    visuals.widgets.inactive.weak_bg_fill = c.field_bg;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, c.field_line);
    visuals.widgets.hovered.bg_fill = c.card;
    visuals.widgets.hovered.weak_bg_fill = c.card;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, c.accent.gamma_multiply(0.65));
    visuals.widgets.active.bg_fill = c.card;
    visuals.widgets.active.weak_bg_fill = c.card;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.5, c.accent);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(7);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(7);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(7);
    ctx.set_visuals(visuals);
    ctx.all_styles_mut(|s| {
        for font in s.text_styles.values_mut() {
            font.size *= k();
        }
        s.spacing.item_spacing = egui::vec2(sc(6.0), sc(6.0));
        s.spacing.button_padding = egui::vec2(sc(10.0), sc(4.0));
        s.spacing.interact_size.y *= k();
    });
}

fn make_thumb(ctx: &egui::Context, frame: &Frame, max: u32) -> Option<egui::TextureHandle> {
    let k = (max as f32 / frame.width.max(frame.height) as f32).min(1.0);
    let (w, h) = (
        (frame.width as f32 * k).round().max(1.0) as u32,
        (frame.height as f32 * k).round().max(1.0) as u32,
    );
    let small = resize(frame, w, h).ok()?;
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for px in small.bgra.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
    Some(ctx.load_texture("save-preview", image, egui::TextureOptions::LINEAR))
}

fn resize(frame: &Frame, w: u32, h: u32) -> Result<Frame> {
    if w == frame.width && h == frame.height {
        return Ok(Frame {
            x: frame.x,
            y: frame.y,
            width: w,
            height: h,
            bgra: frame.bgra.clone(),
        });
    }
    let src = Dib::new(frame.width, frame.height)?;
    src.copy_from(&frame.bgra);
    let dst = Dib::new(w.max(1), h.max(1))?;
    unsafe {
        SetStretchBltMode(dst.dc, HALFTONE);
        StretchBlt(
            dst.dc,
            0,
            0,
            w as i32,
            h as i32,
            src.dc,
            0,
            0,
            frame.width as i32,
            frame.height as i32,
            SRCCOPY,
        );
    }
    Ok(dst.to_frame(0, 0))
}

/// 编码到内存只为了量体积，不落盘。
fn encode_size(frame: &Frame, fmt: Fmt, quality: i32) -> Result<usize> {
    let rgba = clippin_capture::screen::to_rgba(frame);
    let mut buf: Vec<u8> = Vec::new();
    match fmt {
        Fmt::Png => {
            rgba.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
                .context("PNG 编码失败")?;
        }
        Fmt::Jpg => {
            let rgb = image::DynamicImage::ImageRgba8(rgba).to_rgb8();
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut buf,
                quality.clamp(1, 100) as u8,
            );
            enc.encode_image(&rgb).context("JPEG 编码失败")?;
        }
        Fmt::Bmp => {
            let rgb = image::DynamicImage::ImageRgba8(rgba).to_rgb8();
            rgb.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Bmp)
                .context("BMP 编码失败")?;
        }
    }
    Ok(buf.len())
}

fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "clippin".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "clippin".to_owned());
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "png".to_owned());
    let dir = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    for i in 1..9999 {
        let candidate = dir.join(format!("{stem}_{i}.{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    path.to_path_buf()
}

fn near_cursor(w: f32, h: f32) -> [f32; 2] {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut info) != 0 {
            // 夹进工作区，否则窗口下半截会掉到任务栏下面去
            let work = info.rcWork;
            let x =
                (pt.x - (w / 2.0) as i32).clamp(work.left, (work.right - w as i32).max(work.left));
            let y =
                (pt.y - (h / 2.0) as i32).clamp(work.top, (work.bottom - h as i32).max(work.top));
            return [x as f32, y as f32];
        }
        [
            (pt.x as f32 - w / 2.0).max(0.0),
            (pt.y as f32 - h / 2.0).max(0.0),
        ]
    }
}

fn main() -> Result<()> {
    clippin_core::logging::install_panic_hook("save");
    let mut src: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => out = args.next().map(PathBuf::from),
            other if !other.starts_with('-') => src = Some(PathBuf::from(other)),
            _ => {}
        }
    }
    let src = src.context("用法: clippin-save <图片> [--out 结果文件]")?;
    let frame = load_png(&src.to_string_lossy()).context("读不到图片")?;
    let config = Config::load();
    i18n::set_lang_str(&config.language);
    let ui_theme = if clippin_core::shell::resolve_dark_theme(&config.theme) {
        Theme::Dark
    } else {
        Theme::Light
    };
    let colors = SaveColors::from_theme(
        ui_theme,
        clippin_core::config::parse_hex_rgb(&config.theme_accent),
    );

    // 不声明 DPI 感知的话，125% 缩放下窗口会被系统虚拟化，
    // egui 按逻辑像素排出来的内容就会超出真实窗口。
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([W * k(), H * k()])
        .with_min_inner_size([sc(760.0), sc(460.0)])
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(true)
        .with_position(near_cursor(W * k(), H * k()))
        .with_title(tr("保存图像", "Save Image"));
    if let Some((rgba, w, h)) = clippin_core::shell::load_exe_icon_rgba(64) {
        viewport = viewport.with_icon(Arc::new(egui::IconData {
            rgba,
            width: w,
            height: h,
        }));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "ClipPin 保存",
        options,
        Box::new(move |cc| Ok(Box::new(SaveApp::new(cc, frame, &config, out, colors)))),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(())
}
