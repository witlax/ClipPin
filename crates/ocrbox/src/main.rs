#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 截图 OCR 窗口（PixPin 风格）：左边原图，右边识别结果。
//!
//! 由覆盖层在按下「识别文字」时拉起：`clippin-ocr <源PNG>`。
//! 识别用 Windows 自带的 `Windows.Media.Ocr`，不额外打包模型，
//! 不联网、不占体积；系统没装语言包时会退回英文引擎。

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use clippin_capture::screen::load_png;

use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

use clippin_ui_kit::{action, ActionId, IconId, Metrics, Role, Theme};

#[derive(Clone, Copy)]
struct OcrColors {
    bg: egui::Color32,
    card: egui::Color32,
    line: egui::Color32,
    text: egui::Color32,
    dim: egui::Color32,
    accent: egui::Color32,
    sel: egui::Color32,
    danger: egui::Color32,
    dark: bool,
}

impl OcrColors {
    fn from_theme(theme: Theme) -> Self {
        let c = |r: Role| {
            let [r, g, b] = r.rgb(theme);
            egui::Color32::from_rgb(r, g, b)
        };
        Self {
            bg: c(Role::Base),
            card: c(Role::Surface),
            line: c(Role::Border),
            text: c(Role::TextPrimary),
            dim: c(Role::TextSecondary),
            accent: c(Role::Accent),
            sel: c(Role::SelectedFill),
            danger: c(Role::Danger),
            dark: theme == Theme::Dark,
        }
    }
}

/// 图标 + 文字同排（图标用内嵌 `ClipPin Icons`，文字用系统中文字体）。
fn icon_text(icon: IconId, text: &str, size: f32, color: egui::Color32) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let mut job = LayoutJob::default();
    job.append(
        &icon.code().to_string(),
        0.0,
        TextFormat {
            font_id: egui::FontId::new(
                size,
                egui::FontFamily::Name(clippin_ui_kit::ICON_FAMILY.into()),
            ),
            color,
            ..Default::default()
        },
    );
    job.append(
        &format!(" {text}"),
        0.0,
        TextFormat {
            font_id: egui::FontId::proportional(size),
            color,
            ..Default::default()
        },
    );
    job
}

const W: f32 = 900.0;
const H: f32 = 560.0;

static SCALE: OnceLock<f32> = OnceLock::new();

fn sc(v: f32) -> f32 {
    v * SCALE.get().copied().unwrap_or(1.0)
}

/// 排版模式：识别结果怎么断行。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// 一行一行照抄，最接近原图版式
    Raw,
    /// 段落合并：行尾没有句末标点就接着往下连
    Para,
    /// 去掉中文之间的多余空格
    Tight,
}

impl Layout {
    fn label(self) -> &'static str {
        match self {
            Layout::Raw => "保留换行",
            Layout::Para => "合并段落",
            Layout::Tight => "去多余空格",
        }
    }
}

fn main() -> Result<()> {
    clippin_core::logging::install_panic_hook("ocr");
    let path = std::env::args()
        .nth(1)
        .context("用法：clippin-ocr <图片路径>")?;
    let cfg = clippin_core::config::Config::load();
    let ui_theme = if clippin_core::shell::resolve_dark_theme(&cfg.theme) {
        Theme::Dark
    } else {
        Theme::Light
    };
    let colors = OcrColors::from_theme(ui_theme);
    // 临时图归属：只有专属目录内符合自有命名的文件才由本程序负责回收；
    // 命令行传入的外部图片一律只读，绝不删除。
    let temp_dir = clippin_core::temp_image::ocr_temp_dir();
    let _ = clippin_core::temp_image::cleanup_idle(
        &temp_dir,
        std::time::SystemTime::now(),
        &clippin_core::temp_image::process_alive,
    );
    let owned = clippin_core::temp_image::is_owned_path(&temp_dir, std::path::Path::new(&path));
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let _ = pt;
    }
    let scale = system_scale();
    let _ = SCALE.set(scale);

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([W * scale, H * scale])
        .with_min_inner_size([520.0 * scale, 360.0 * scale])
        .with_title("ClipPin 文字识别")
        .with_decorations(true);
    if let Some((rgba, w, h)) = clippin_core::shell::load_exe_icon_rgba(64) {
        viewport = viewport.with_icon(std::sync::Arc::new(egui::IconData {
            rgba,
            width: w,
            height: h,
        }));
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let app = OcrApp::new(path, owned, colors);
    eframe::run_native(
        "ClipPin 文字识别",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_pixels_per_point(1.0);
            install_fonts(&cc.egui_ctx);
            apply_visuals(&cc.egui_ctx, colors);
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

fn apply_visuals(ctx: &egui::Context, c: OcrColors) {
    let mut visuals = if c.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = c.bg;
    visuals.window_fill = c.card;
    visuals.override_text_color = Some(c.text);
    visuals.selection.bg_fill = c.sel;
    ctx.set_visuals(visuals);
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    // 与面板/覆盖层同一份内嵌图标字体
    fonts.font_data.insert(
        clippin_ui_kit::ICON_FAMILY.to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(clippin_ui_kit::ICON_FONT)),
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
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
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

fn system_scale() -> f32 {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, ReleaseDC, LOGPIXELSX};
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() {
            return 1.0;
        }
        let dpi = GetDeviceCaps(dc, LOGPIXELSX as i32) as f32;
        ReleaseDC(std::ptr::null_mut(), dc);
        (dpi / 96.0).clamp(1.0, 3.0)
    }
}

// ---------------------------------------------------------------- OCR 引擎

/// 用系统 OCR 识别整张图，按行返回。
fn recognize(path: &str) -> Result<Vec<String>> {
    use windows::core::HSTRING;
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::BitmapDecoder;
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::{FileAccessMode, StorageFile};

    // WinRT 的异步调用在 MTA 线程上可以直接 .join() 阻塞等待
    let _ = windows::core::init_mta();

    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))
        .context("打开图片失败")?
        .join()
        .context("打开图片失败")?;
    let stream = file
        .OpenAsync(FileAccessMode::Read)
        .context("读取图片失败")?
        .join()
        .context("读取图片失败")?;
    let decoder = BitmapDecoder::CreateAsync(&stream)
        .context("解码图片失败")?
        .join()
        .context("解码图片失败")?;
    let bitmap = decoder
        .GetSoftwareBitmapAsync()
        .context("转位图失败")?
        .join()
        .context("转位图失败")?;

    // 优先用户配置语言，失败再按中文、英文兜底
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .or_else(|_| {
            let lang = Language::CreateLanguage(&HSTRING::from("zh-Hans-CN"))?;
            OcrEngine::TryCreateFromLanguage(&lang)
        })
        .or_else(|_| {
            let lang = Language::CreateLanguage(&HSTRING::from("en-US"))?;
            OcrEngine::TryCreateFromLanguage(&lang)
        })
        .context("系统没有可用的 OCR 语言包")?;

    let result = engine
        .RecognizeAsync(&bitmap)
        .context("识别失败")?
        .join()
        .context("识别失败")?;
    let lines = result.Lines().context("读取识别结果失败")?;
    let mut out = Vec::new();
    for line in lines {
        out.push(line.Text().map(|t| t.to_string_lossy()).unwrap_or_default());
    }
    Ok(out)
}

/// 按用户选的方式把若干行拼成一段文本。
fn relayout(lines: &[String], mode: Layout) -> String {
    match mode {
        Layout::Raw => lines.join("\n"),
        Layout::Para => {
            let mut out = String::new();
            for line in lines {
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                if out.is_empty() {
                    out.push_str(t);
                    continue;
                }
                let ends = t
                    .chars()
                    .last()
                    .map(|c| "。！？.!?：:；;".contains(c))
                    .unwrap_or(false);
                // 上一句已经收尾就另起一段，否则直接接上
                let prev_end = out
                    .chars()
                    .last()
                    .map(|c| "。！？.!?：:；;".contains(c))
                    .unwrap_or(false);
                if prev_end {
                    out.push('\n');
                } else if out
                    .chars()
                    .last()
                    .map(|c| c.is_ascii_alphanumeric())
                    .unwrap_or(false)
                    && t.chars()
                        .next()
                        .map(|c| c.is_ascii_alphanumeric())
                        .unwrap_or(false)
                {
                    out.push(' ');
                }
                out.push_str(t);
                if ends && !out.is_empty() {
                    // 句子结束，下一行另起段（Para 模式靠 prev_end 判断）
                }
            }
            out
        }
        Layout::Tight => {
            let joined = lines.join("\n");
            let mut out = String::with_capacity(joined.len());
            let mut prev: Option<char> = None;
            let mut chars = joined.chars().peekable();
            while let Some(ch) = chars.next() {
                if ch == ' ' {
                    let next_is_cjk = chars.peek().copied().map(is_cjk).unwrap_or(false);
                    let prev_cjk = prev.map(is_cjk).unwrap_or(false);
                    if prev_cjk || next_is_cjk {
                        continue;
                    }
                }
                out.push(ch);
                prev = Some(ch);
            }
            out
        }
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3000..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

fn set_clipboard(text: &str) -> bool {
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = utf16.len() * 2;
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if h.is_null() {
            CloseClipboard();
            return false;
        }
        let p = GlobalLock(h);
        std::ptr::copy_nonoverlapping(utf16.as_ptr(), p as *mut u16, utf16.len());
        GlobalUnlock(h);
        SetClipboardData(13, h); // CF_UNICODETEXT
        CloseClipboard();
        true
    }
}

// ---------------------------------------------------------------- 窗口

struct OcrApp {
    path: PathBuf,
    /// 是否为本程序自有临时图：只有自有文件在正常关闭时回收，外部路径只读。
    owned_temp: bool,
    colors: OcrColors,
    texture: Option<egui::TextureHandle>,
    image_size: (u32, u32),
    lines: Vec<String>,
    text: String,
    mode: Layout,
    busy: bool,
    rx: Option<Receiver<Result<Vec<String>>>>,
    status: String,
    error: Option<String>,
    first_frame: bool,
}

impl Drop for OcrApp {
    fn drop(&mut self) {
        if self.owned_temp {
            let dir = clippin_core::temp_image::ocr_temp_dir();
            let _ = clippin_core::temp_image::release_owned(&dir, &self.path);
        }
    }
}

impl OcrApp {
    fn new(path: String, owned_temp: bool, colors: OcrColors) -> Self {
        let path = PathBuf::from(path);
        let mut app = Self {
            path,
            owned_temp,
            colors,
            texture: None,
            image_size: (0, 0),
            lines: Vec::new(),
            text: String::new(),
            mode: Layout::Raw,
            busy: true,
            rx: None,
            status: "正在识别…".to_owned(),
            error: None,
            first_frame: true,
        };
        app.start();
        app
    }

    fn start(&mut self) {
        let path = self.path.to_string_lossy().to_string();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(recognize(&path));
        });
        self.rx = Some(rx);
        self.busy = true;
        self.status = "正在识别…".to_owned();
        self.error = None;
    }

    fn load_preview(&mut self, ctx: &egui::Context) {
        if self.texture.is_some() {
            return;
        }
        let Ok(frame) = load_png(&self.path.to_string_lossy()) else {
            return;
        };
        let mut rgba = Vec::with_capacity(frame.bgra.len());
        for px in frame.bgra.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
        self.image_size = (frame.width, frame.height);
        let img = egui::ColorImage::from_rgba_unmultiplied(
            [frame.width as usize, frame.height as usize],
            &rgba,
        );
        self.texture = Some(ctx.load_texture("shot", img, egui::TextureOptions::LINEAR));
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        match rx.try_recv() {
            Ok(Ok(lines)) => {
                self.lines = lines;
                self.text = relayout(&self.lines, self.mode);
                let words: usize = self.text.chars().count();
                self.status = format!("识别完成 · {} 行 · {} 字符", self.lines.len(), words);
                self.busy = false;
                self.rx = None;
            }
            Ok(Err(err)) => {
                self.error = Some(format!("{err:#}"));
                self.status = "识别失败".to_owned();
                self.busy = false;
                self.rx = None;
            }
            Err(_) => {}
        }
    }
}

impl eframe::App for OcrApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let c = self.colors;
        self.poll();
        self.load_preview(&ctx);

        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        let painter = ui.painter().clone();
        painter.rect_filled(ui.max_rect(), 0.0, c.bg);

        egui::Panel::top("head")
            .frame(
                egui::Frame::new()
                    .fill(c.card)
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(IconId::Ocr.code().to_string())
                            .font(egui::FontId::new(
                                sc(18.0),
                                egui::FontFamily::Name(clippin_ui_kit::ICON_FAMILY.into()),
                            ))
                            .color(c.accent),
                    );
                    ui.label(
                        egui::RichText::new("文字识别")
                            .size(sc(15.5))
                            .strong()
                            .color(c.text),
                    );
                    ui.add_space(sc(6.0));
                    let badge_bg = if self.error.is_some() {
                        c.danger.gamma_multiply(0.14)
                    } else if !self.busy {
                        c.sel
                    } else {
                        c.bg
                    };
                    let badge_fg = if self.error.is_some() {
                        c.danger
                    } else if !self.busy {
                        c.accent
                    } else {
                        c.dim
                    };
                    egui::Frame::new()
                        .fill(badge_bg)
                        .corner_radius(egui::CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(&self.status)
                                    .size(sc(12.0))
                                    .color(badge_fg),
                            );
                        });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let close = egui::Button::new(icon_text(
                            action(ActionId::Close).icon,
                            action(ActionId::Close).zh,
                            sc(12.5),
                            c.text,
                        ))
                        .fill(c.bg)
                        .stroke(egui::Stroke::new(1.0, c.line))
                        .corner_radius(egui::CornerRadius::same(7))
                        .min_size(egui::vec2(Metrics::HIT_MIN, Metrics::HIT_MIN * 0.85));
                        if ui.add(close).on_hover_text("关闭（Esc）").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                });
            });

        egui::Panel::bottom("foot")
            .frame(
                egui::Frame::new()
                    .fill(c.card)
                    .stroke(egui::Stroke::new(1.0, c.line))
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("排版方式").size(sc(12.0)).color(c.dim));
                    egui::Frame::new()
                        .fill(c.bg)
                        .stroke(egui::Stroke::new(1.0, c.line))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                for mode in [Layout::Raw, Layout::Para, Layout::Tight] {
                                    let on = self.mode == mode;
                                    let btn = egui::Button::new(
                                        egui::RichText::new(mode.label())
                                            .size(sc(12.0))
                                            .color(if on { c.accent } else { c.dim }),
                                    )
                                    .fill(if on {
                                        c.sel
                                    } else {
                                        egui::Color32::TRANSPARENT
                                    })
                                    .stroke(if on {
                                        egui::Stroke::new(1.0, c.accent.gamma_multiply(0.45))
                                    } else {
                                        egui::Stroke::NONE
                                    })
                                    .corner_radius(egui::CornerRadius::same(6));
                                    if ui.add(btn).clicked() {
                                        self.mode = mode;
                                        self.text = relayout(&self.lines, self.mode);
                                    }
                                }
                            });
                        });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let on_accent = if c.dark {
                            egui::Color32::from_rgb(16, 24, 36)
                        } else {
                            egui::Color32::WHITE
                        };
                        let copy = egui::Button::new(icon_text(
                            action(ActionId::Copy).icon,
                            action(ActionId::Copy).zh,
                            sc(12.5),
                            on_accent,
                        ))
                        .fill(c.accent)
                        .stroke(egui::Stroke::NONE)
                        .corner_radius(egui::CornerRadius::same(7))
                        .min_size(egui::vec2(sc(80.0), Metrics::HIT_MIN));
                        if ui.add(copy).on_hover_text("复制识别结果").clicked()
                            && set_clipboard(&self.text)
                        {
                            self.status = "已复制到剪贴板".to_owned();
                        }
                        if ui
                            .add(
                                egui::Button::new(icon_text(
                                    action(ActionId::SaveAs).icon,
                                    "保存为 txt",
                                    sc(12.5),
                                    c.text,
                                ))
                                .fill(c.bg)
                                .stroke(egui::Stroke::new(1.0, c.line))
                                .corner_radius(egui::CornerRadius::same(7))
                                .min_size(egui::vec2(sc(102.0), Metrics::HIT_MIN)),
                            )
                            .clicked()
                        {
                            self.save_txt();
                        }
                        if ui
                            .add(
                                egui::Button::new(icon_text(
                                    IconId::Reload,
                                    "重新识别",
                                    sc(12.5),
                                    c.text,
                                ))
                                .fill(c.bg)
                                .stroke(egui::Stroke::new(1.0, c.line))
                                .corner_radius(egui::CornerRadius::same(7))
                                .min_size(egui::vec2(sc(96.0), Metrics::HIT_MIN)),
                            )
                            .clicked()
                        {
                            self.start();
                        }
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ui, |ui| {
                let total = ui.available_width();
                let left_w = (total * 0.44).max(sc(220.0));
                ui.horizontal_top(|ui| {
                    // 左：原图卡片
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(left_w, ui.available_height()),
                        egui::Sense::hover(),
                    );
                    ui.painter().rect_filled(rect, sc(10.0), c.card);
                    ui.painter().rect_stroke(
                        rect,
                        sc(10.0),
                        egui::Stroke::new(1.0, c.line),
                        egui::StrokeKind::Inside,
                    );
                    let hdr_h = sc(30.0);
                    let img_info = if self.image_size.0 > 0 {
                        format!("原图预览  ·  {} × {}", self.image_size.0, self.image_size.1)
                    } else {
                        "原图预览".to_owned()
                    };
                    ui.painter().text(
                        egui::pos2(rect.left() + sc(12.0), rect.top() + hdr_h * 0.5),
                        egui::Align2::LEFT_CENTER,
                        img_info,
                        egui::FontId::proportional(sc(12.0)),
                        c.dim,
                    );
                    ui.painter().rect_filled(
                        egui::Rect::from_min_size(
                            egui::pos2(rect.left() + 1.0, rect.top() + hdr_h),
                            egui::vec2((rect.width() - 2.0).max(0.0), 1.0),
                        ),
                        0.0,
                        c.line,
                    );
                    let preview_box = egui::Rect::from_min_max(
                        egui::pos2(rect.left(), rect.top() + hdr_h + 1.0),
                        rect.right_bottom(),
                    )
                    .shrink(sc(10.0));
                    if let Some(tex) = &self.texture {
                        let native = tex.resolution_vec2();
                        let k = (preview_box.width() / native.x.max(1.0))
                            .min(preview_box.height() / native.y.max(1.0))
                            .min(1.0);
                        let size = native * k;
                        let dst = egui::Rect::from_center_size(preview_box.center(), size);
                        ui.painter().with_clip_rect(preview_box).image(
                            tex.id(),
                            dst,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                    } else {
                        ui.painter().text(
                            preview_box.center(),
                            egui::Align2::CENTER_CENTER,
                            "载入预览…",
                            egui::FontId::proportional(sc(13.0)),
                            c.dim,
                        );
                    }

                    ui.add_space(sc(12.0));

                    // 右：识别结果卡片
                    egui::Frame::new()
                        .fill(c.card)
                        .stroke(egui::Stroke::new(1.0, c.line))
                        .corner_radius(egui::CornerRadius::same(10))
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.set_min_height(ui.available_height() - sc(4.0));
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new("识别结果（可直接编辑）")
                                        .size(sc(12.0))
                                        .color(c.dim),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} 字符",
                                                self.text.chars().count()
                                            ))
                                            .size(sc(11.5))
                                            .color(c.dim),
                                        );
                                    },
                                );
                            });
                            let (div, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 1.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(div, 0.0, c.line);
                            ui.add_space(sc(4.0));
                            if let Some(err) = &self.error {
                                ui.label(
                                    egui::RichText::new(err)
                                        .size(sc(12.5))
                                        .color(c.danger),
                                );
                            }
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::multiline(&mut self.text)
                                        .frame(egui::Frame::NONE)
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(16)
                                        .font(egui::FontId::proportional(sc(14.0)))
                                        .text_color(c.text),
                                );
                            });
                        });
                });
            });

        if self.first_frame {
            self.first_frame = false;
            ui.ctx().request_repaint();
        }
        if self.busy {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(120));
        }
    }
}

impl OcrApp {
    fn save_txt(&mut self) {
        let name = self
            .path
            .file_stem()
            .map(|s| format!("{}.txt", s.to_string_lossy()))
            .unwrap_or_else(|| "ocr.txt".to_owned());
        let Some(out) = pick_txt_save_path(&name) else {
            return;
        };
        match std::fs::write(&out, &self.text) {
            Ok(_) => self.status = format!("已保存到 {}", out.display()),
            Err(err) => self.error = Some(format!("保存失败：{err}")),
        }
    }
}

fn pick_txt_save_path(default_name: &str) -> Option<PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetSaveFileNameW, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let mut buf = vec![0u16; 1024];
    for (i, c) in default_name.encode_utf16().take(buf.len() - 1).enumerate() {
        buf[i] = c;
    }
    let filter: Vec<u16> = "纯文本 (*.txt)\0*.txt\0所有文件 (*.*)\0*.*\0"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let def_ext: Vec<u16> = "txt".encode_utf16().chain(std::iter::once(0)).collect();
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = clippin_core::shell::foreground_window();
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrDefExt = def_ext.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST;
    if unsafe { GetSaveFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let end = buf.iter().position(|c| *c == 0).unwrap_or(0);
    let target = String::from_utf16_lossy(&buf[..end]);
    (!target.is_empty()).then(|| PathBuf::from(target))
}
