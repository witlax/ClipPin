#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 截图 OCR 窗口（PixPin 风格）：左边原图（带可点击交互识别框），右边识别结果编辑区。
//!
//! 识别链路优化：
//! 1) 图像预处理：对小尺寸 UI 截图自动 CatmullRom 2~3× 超分、暗色模式自动反色为黑字白底、
//!    低对比度拉伸 + 轻量锐化 + 36px 留白安全边，大幅提升 Windows.Media.Ocr 对中文、代码与深色界面的识别率；
//! 2) 词级坐标还原：直接读取 `OcrWord::BoundingRect` 映射回原图坐标，智能去除中文字符间多余空格、
//!    保留英文词距与宽列间距，并在左侧原图叠加可悬停/点击单行复制的文本高亮框；
//! 3) 原生 DPI 排版：完整双栏竖排容器，彻底消除旧版右侧文本框被挤出视口的显示异常。

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

use anyhow::{Context, Result};
use clippin_core::i18n::{self, is_en, tr};
use image::{imageops::FilterType, Rgba, RgbaImage};

use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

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
    fn from_theme(theme: Theme, custom_accent: Option<[u8; 3]>) -> Self {
        let c = |r: Role| {
            let [r, g, b] = r.rgb(theme);
            egui::Color32::from_rgb(r, g, b)
        };
        let dark = theme == Theme::Dark;
        let accent = custom_accent
            .map(|[r, g, b]| egui::Color32::from_rgb(r, g, b))
            .unwrap_or_else(|| c(Role::Accent));
        let card = c(Role::Surface);
        let sel = if custom_accent.is_some() {
            let t = if dark { 0.24 } else { 0.12 };
            let ch = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
            egui::Color32::from_rgb(
                ch(card.r(), accent.r()),
                ch(card.g(), accent.g()),
                ch(card.b(), accent.b()),
            )
        } else {
            c(Role::SelectedFill)
        };
        Self {
            bg: c(Role::Base),
            card,
            line: c(Role::Border),
            text: c(Role::TextPrimary),
            dim: c(Role::TextSecondary),
            accent,
            sel,
            danger: c(Role::Danger),
            dark,
        }
    }
}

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
    if !text.is_empty() {
        job.append(
            &format!(" {text}"),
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

const W: f32 = 920.0;
const H: f32 = 580.0;
const OCR_PAD: u32 = 36;

/// 排版模式：识别结果如何断行与清理空格。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// 智能排版：去除中文字符间多余空格、保留英文词距与换行
    Smart,
    /// 段落合并：行尾非句末标点自动续行合并为整段
    Para,
    /// 保留引擎原始换行与空格
    Raw,
}

impl Layout {
    fn label(self) -> &'static str {
        match self {
            Layout::Smart => tr("智能排版", "Smart"),
            Layout::Para => tr("合并段落", "Paragraphs"),
            Layout::Raw => tr("保留原样", "Raw"),
        }
    }
}

/// 识别出的一行及其在原图像素坐标系下的外接框。
#[derive(Clone, Debug)]
struct RecognizedLine {
    /// 智能拼合后的干净文本（无多余中文空格）
    smart: String,
    /// 引擎原始行文本
    raw: String,
    /// 原图像素坐标 `(x0, y0, x1, y1)`
    rect: (f32, f32, f32, f32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OcrEngineKind {
    /// PaddleOCR PP-OCRv4（RapidOCR-json 离线高精度引擎，与 PixPin 同源模型）
    RapidOcr,
    /// Windows 系统内置 Windows.Media.Ocr（零额外体积兜底）
    WindowsOcr,
}

impl OcrEngineKind {
    fn label(self) -> &'static str {
        match self {
            OcrEngineKind::RapidOcr => tr("PP-OCRv4 高精度", "PP-OCRv4 Accurate"),
            OcrEngineKind::WindowsOcr => tr("Windows 系统 OCR", "Windows OCR"),
        }
    }
}

#[derive(Clone, Debug)]
struct OcrOutput {
    lines: Vec<RecognizedLine>,
    engine_label: String,
}

#[derive(Clone, Debug)]
struct LangOption {
    tag: String,
    display: String,
}

fn main() -> Result<()> {
    clippin_core::logging::install_panic_hook("ocr");
    let mut args = std::env::args().skip(1);
    let mut stdout_mode = false;
    let mut path_arg: Option<String> = None;
    for arg in args.by_ref() {
        if arg == "--stdout" {
            stdout_mode = true;
        } else if path_arg.is_none() {
            path_arg = Some(arg);
        }
    }
    let path = path_arg.context("用法：clippin-ocr [--stdout] <图片路径>")?;
    if stdout_mode {
        let preferred = if find_rapidocr_dir().is_some() {
            OcrEngineKind::RapidOcr
        } else {
            OcrEngineKind::WindowsOcr
        };
        let out = recognize(&path, preferred, "auto")?;
        println!("{}", relayout(&out.lines, Layout::Smart));
        return Ok(());
    }
    let cfg = clippin_core::config::Config::load();
    i18n::set_lang_str(&cfg.language);
    let ui_theme = if clippin_core::shell::resolve_dark_theme(&cfg.theme) {
        Theme::Dark
    } else {
        Theme::Light
    };
    let colors = OcrColors::from_theme(
        ui_theme,
        clippin_core::config::parse_hex_rgb(&cfg.theme_accent),
    );

    let temp_dir = clippin_core::temp_image::ocr_temp_dir();
    let _ = clippin_core::temp_image::cleanup_idle(
        &temp_dir,
        std::time::SystemTime::now(),
        &clippin_core::temp_image::process_alive,
    );
    let owned = clippin_core::temp_image::is_owned_path(&temp_dir, std::path::Path::new(&path));
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([W, H])
        .with_min_inner_size([600.0, 380.0])
        .with_title(tr("ClipPin 文字识别", "ClipPin OCR"))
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
    visuals.extreme_bg_color = c.card;
    visuals.override_text_color = Some(c.text);
    visuals.selection.bg_fill = c.sel;
    visuals.selection.stroke = egui::Stroke::new(1.0, c.accent);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(7);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(7);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(7);
    ctx.set_visuals(visuals);
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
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

// ---------------------------------------------------------------- OCR 图像预处理与识别

/// 预处理结果：BGRA 字节流 + 尺寸 + 实际放大倍数 + 安全边距。
struct Preprocessed {
    bgra: Vec<u8>,
    width: u32,
    height: u32,
    scale: f32,
    pad: u32,
}

fn mean_luma(img: &RgbaImage) -> f32 {
    let mut sum = 0u64;
    let mut count = 0u64;
    // 步进采样，毫秒内算出整图亮度
    let step = ((img.width() * img.height()) / 16_000).max(1) as usize;
    for px in img.pixels().step_by(step) {
        let l = (px[0] as u32 * 299 + px[1] as u32 * 587 + px[2] as u32 * 114) / 1000;
        sum += l as u64;
        count += 1;
    }
    if count == 0 {
        255.0
    } else {
        sum as f32 / count as f32
    }
}

/// 面向 Windows.Media.Ocr 的高准确率预处理：
/// - 自动超分小字号截图（CatmullRom 锐利双三次插值）
/// - 可选暗色模式反色为黑字白底
/// - 温和对比度拉伸 + 轻量锐化
/// - 四周补 36px 白色安全边（防止贴边首尾字漏识别）
fn preprocess_rgba(src: &RgbaImage, invert: bool) -> Preprocessed {
    let (w0, h0) = src.dimensions();
    let desired_scale = if h0 < 100 || w0 < 220 {
        3.0_f32
    } else if h0 < 380 || w0 < 640 {
        2.5_f32
    } else if h0 < 850 {
        2.0_f32
    } else {
        1.5_f32
    };
    let max_dim = 2600.0_f32;
    let limit = max_dim / (w0.max(h0).max(1) as f32);
    let scale = desired_scale.min(limit).max(1.0);

    let nw = ((w0 as f32 * scale).round() as u32).max(1);
    let nh = ((h0 as f32 * scale).round() as u32).max(1);
    let mut work = if (scale - 1.0).abs() > 0.05 {
        image::imageops::resize(src, nw, nh, FilterType::CatmullRom)
    } else {
        src.clone()
    };

    // 暗色背景反色并拍平透明通道到纯白底
    let mut min_l = 255u8;
    let mut max_l = 0u8;
    for px in work.pixels_mut() {
        let a = px[3] as f32 / 255.0;
        let mut r = (px[0] as f32 * a + 255.0 * (1.0 - a)).round() as u8;
        let mut g = (px[1] as f32 * a + 255.0 * (1.0 - a)).round() as u8;
        let mut b = (px[2] as f32 * a + 255.0 * (1.0 - a)).round() as u8;
        if invert {
            r = 255 - r;
            g = 255 - g;
            b = 255 - b;
        }
        let l = ((r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000) as u8;
        min_l = min_l.min(l);
        max_l = max_l.max(l);
        *px = Rgba([r, g, b, 255]);
    }

    // 低对比度图温和拉伸（保留抗锯齿层次，不做破坏性二值化）
    let span = max_l.saturating_sub(min_l);
    if (20..215).contains(&span) {
        let lo = min_l as f32;
        let gain = 255.0 / span as f32;
        for px in work.pixels_mut() {
            for ch in 0..3 {
                px[ch] = (((px[ch] as f32 - lo) * gain).clamp(0.0, 255.0)).round() as u8;
            }
        }
    }

    // 轻量锐化增强细小汉字笔画边缘
    let sharp = image::imageops::unsharpen(&work, 0.85, 4);

    // 加 36px 白色安全边并转 BGRA8
    let pad = OCR_PAD;
    let pw = nw + pad * 2;
    let ph = nh + pad * 2;
    let mut bgra = vec![255u8; (pw * ph * 4) as usize];
    for y in 0..nh {
        let dst_row = ((y + pad) * pw + pad) as usize * 4;
        for x in 0..nw {
            let p = sharp.get_pixel(x, y);
            let o = dst_row + x as usize * 4;
            bgra[o] = p[2];
            bgra[o + 1] = p[1];
            bgra[o + 2] = p[0];
            bgra[o + 3] = 255;
        }
    }

    Preprocessed {
        bgra,
        width: pw,
        height: ph,
        scale,
        pad,
    }
}

fn available_languages() -> Vec<LangOption> {
    use windows::Media::Ocr::OcrEngine;
    let _ = windows::core::init_mta();
    let mut out = vec![LangOption {
        tag: "auto".to_owned(),
        display: "自动（优先中文）".to_owned(),
    }];
    if let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() {
        for lang in langs {
            let tag = lang
                .LanguageTag()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();
            let display = lang
                .DisplayName()
                .map(|s| s.to_string_lossy())
                .unwrap_or_else(|_| tag.clone());
            if !tag.is_empty() && !out.iter().any(|l| l.tag.eq_ignore_ascii_case(&tag)) {
                out.push(LangOption { tag, display });
            }
        }
    }
    out
}

fn create_engine(lang_tag: &str) -> Result<(windows::Media::Ocr::OcrEngine, String)> {
    use windows::core::HSTRING;
    use windows::Globalization::Language;
    use windows::Media::Ocr::OcrEngine;

    if !lang_tag.is_empty() && !lang_tag.eq_ignore_ascii_case("auto") {
        let lang = Language::CreateLanguage(&HSTRING::from(lang_tag))
            .context("创建指定 OCR 语言失败")?;
        let engine = OcrEngine::TryCreateFromLanguage(&lang)
            .with_context(|| format!("系统未安装 {lang_tag} OCR 语言包"))?;
        return Ok((engine, lang_tag.to_owned()));
    }

    // 自动模式：优先简体中文（可同时识别中英文和数字），再回退系统用户语言与英文
    for tag in ["zh-Hans-CN", "zh-CN", "zh-Hant-TW"] {
        if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(tag)) {
            if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                return Ok((engine, tag.to_owned()));
            }
        }
    }
    if let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
        let tag = engine
            .RecognizerLanguage()
            .and_then(|l| l.LanguageTag())
            .map(|s| s.to_string_lossy())
            .unwrap_or_else(|_| "user".to_owned());
        return Ok((engine, tag));
    }
    let lang = Language::CreateLanguage(&HSTRING::from("en-US"))?;
    let engine = OcrEngine::TryCreateFromLanguage(&lang)
        .context("系统没有可用的 OCR 语言包（请在 Windows 设置中安装中文语言包）")?;
    Ok((engine, "en-US".to_owned()))
}

fn run_engine_once(
    engine: &windows::Media::Ocr::OcrEngine,
    prep: &Preprocessed,
) -> Result<Vec<RecognizedLine>> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Storage::Streams::DataWriter;

    let writer = DataWriter::new().context("创建内存缓冲失败")?;
    writer.WriteBytes(&prep.bgra).context("写入像素缓冲失败")?;
    let buffer = writer.DetachBuffer().context("提取像素缓冲失败")?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        prep.width as i32,
        prep.height as i32,
    )
    .context("构造 OCR 位图失败")?;

    let result = engine
        .RecognizeAsync(&bitmap)
        .context("启动识别失败")?
        .join()
        .context("执行识别失败")?;
    let lines = result.Lines().context("读取识别行失败")?;

    let pad = prep.pad as f32;
    let inv_scale = 1.0 / prep.scale.max(0.01);
    let mut out = Vec::new();
    for line in lines {
        let raw = line.Text().map(|t| t.to_string_lossy()).unwrap_or_default();
        let mut word_boxes: Vec<(String, f32, f32, f32, f32)> = Vec::new();
        if let Ok(words) = line.Words() {
            for word in words {
                let text = word.Text().map(|t| t.to_string_lossy()).unwrap_or_default();
                if text.is_empty() {
                    continue;
                }
                if let Ok(r) = word.BoundingRect() {
                    let x0 = ((r.X - pad) * inv_scale).max(0.0);
                    let y0 = ((r.Y - pad) * inv_scale).max(0.0);
                    let x1 = ((r.X + r.Width - pad) * inv_scale).max(x0);
                    let y1 = ((r.Y + r.Height - pad) * inv_scale).max(y0);
                    word_boxes.push((text, x0, y0, x1, y1));
                }
            }
        }
        let smart = if word_boxes.is_empty() {
            tighten_cjk_spaces(&raw)
        } else {
            join_words_smart(&word_boxes)
        };
        let rect = if word_boxes.is_empty() {
            (0.0, 0.0, 0.0, 0.0)
        } else {
            let mut x0 = f32::INFINITY;
            let mut y0 = f32::INFINITY;
            let mut x1 = 0.0_f32;
            let mut y1 = 0.0_f32;
            for &(_, wx0, wy0, wx1, wy1) in &word_boxes {
                x0 = x0.min(wx0);
                y0 = y0.min(wy0);
                x1 = x1.max(wx1);
                y1 = y1.max(wy1);
            }
            (x0, y0, x1, y1)
        };
        if !smart.trim().is_empty() {
            out.push(RecognizedLine { smart, raw, rect });
        }
    }
    Ok(out)
}

fn score_lines(lines: &[RecognizedLine]) -> usize {
    lines
        .iter()
        .map(|l| l.smart.chars().filter(|c| !c.is_whitespace()).count())
        .sum()
}

/// 查找高精度离线 PP-OCRv4 引擎目录（支持安装包同级 ocr\、数据目录 ocr\ 以及开发目录 vendor\ocr\）。
fn find_rapidocr_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    candidates.push(clippin_core::paths::app_root().join("ocr"));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("ocr"));
            // cargo run / target/debug 或 target/release 时顺便找项目根的 vendor/ocr
            if let Some(root) = dir.parent().and_then(|p| p.parent()) {
                candidates.push(root.join("vendor").join("ocr"));
            }
        }
    }
    candidates.push(clippin_core::paths::data_dir().join("ocr"));
    for dir in candidates {
        let exe = dir.join("RapidOCR-json.exe");
        let rec = dir.join("models").join("rec_ch_PP-OCRv4_infer.onnx");
        let det = dir.join("models").join("ch_PP-OCRv4_det_infer.onnx");
        if exe.exists() && rec.exists() && det.exists() {
            return Some(dir);
        }
    }
    None
}

/// 通过 RapidOCR-json（PP-OCRv4 ONNX）进行高精度离线识别。
fn recognize_rapidocr(path: &str, ocr_dir: &std::path::Path) -> Result<OcrOutput> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let exe = ocr_dir.join("RapidOCR-json.exe");
    let models = ocr_dir.join("models");

    // 若图片路径含非 ASCII 字符（如中文用户名目录），复制到纯 ASCII 临时文件以防 OpenCV 路径解码失败
    let mut temp_copy: Option<PathBuf> = None;
    let img_arg = if path.is_ascii() {
        PathBuf::from(path)
    } else {
        let tmp = std::env::temp_dir().join(format!(
            "clippin-ocr-in-{}-{}.png",
            std::process::id(),
            clippin_core::db::now_ts()
        ));
        std::fs::copy(path, &tmp).context("复制临时 OCR 图片失败")?;
        temp_copy = Some(tmp.clone());
        tmp
    };

    let output = std::process::Command::new(&exe)
        .arg(format!("--models={}", models.display()))
        .arg("--det=ch_PP-OCRv4_det_infer.onnx")
        .arg("--cls=ch_ppocr_mobile_v2.0_cls_infer.onnx")
        .arg("--rec=rec_ch_PP-OCRv4_infer.onnx")
        .arg("--keys=dict_chinese.txt")
        .arg("--padding=50")
        .arg("--maxSideLen=1600")
        .arg("--ensureAscii=0")
        .arg(format!("--image_path={}", img_arg.display()))
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("启动 PP-OCRv4 识别引擎失败")?;

    if let Some(tmp) = temp_copy {
        let _ = std::fs::remove_file(tmp);
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let json_line = stdout
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'))
        .context("PP-OCRv4 未返回有效 JSON 结果")?;

    let items = parse_rapidocr_json(json_line)?;
    let lines = group_rapidocr_lines(items);
    Ok(OcrOutput {
        lines,
        engine_label: "PP-OCRv4 高精度".to_owned(),
    })
}

#[derive(Clone, Debug)]
struct RapidBox {
    text: String,
    score: f32,
    rect: (f32, f32, f32, f32),
}

/// 解析 RapidOCR-json 输出行中的 `data` 数组（零额外依赖，正确处理转义与 UTF-8）。
fn parse_rapidocr_json(line: &str) -> Result<Vec<RapidBox>> {
    // code == 101 表示图片中无文字（正常空结果）
    if line.contains("\"code\":101") {
        return Ok(Vec::new());
    }
    let Some(data_pos) = line.find("\"data\":[") else {
        anyhow::bail!("OCR 引擎返回异常：{line}");
    };
    let bytes = line.as_bytes();
    let mut i = data_pos + "\"data\":[".len();
    let mut out = Vec::new();

    while i < bytes.len() {
        while i < bytes.len() && bytes[i] != b'{' && bytes[i] != b']' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b']' {
            break;
        }
        // 找到单个对象 {...}（跳过字符串内的括号）
        let start = i;
        let mut depth = 0i32;
        let mut in_str = false;
        let mut esc = false;
        while i < bytes.len() {
            let b = bytes[i];
            if in_str {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    in_str = false;
                }
            } else if b == b'"' {
                in_str = true;
            } else if b == b'{' {
                depth += 1;
            } else if b == b'}' {
                depth -= 1;
                if depth == 0 {
                    i += 1;
                    break;
                }
            }
            i += 1;
        }
        let obj = &line[start..i];
        let Some(text) = extract_json_string(obj, "\"text\":\"") else {
            continue;
        };
        let score = extract_json_number(obj, "\"score\":").unwrap_or(1.0);
        let rect = extract_json_box(obj).unwrap_or((0.0, 0.0, 0.0, 0.0));
        // 过滤明显误识别图标的低置信度 1~2 字噪点
        let char_count = text.trim().chars().count();
        if char_count == 0 || (score < 0.65 && char_count <= 2) || score < 0.45 {
            continue;
        }
        out.push(RapidBox { text, score, rect });
    }
    Ok(out)
}

fn extract_json_string(obj: &str, key: &str) -> Option<String> {
    let start = obj.find(key)? + key.len();
    let mut chars = obj[start..].chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        if c == '"' {
            return Some(out);
        }
        if c == '\\' {
            match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let mut hex = String::with_capacity(4);
                    for _ in 0..4 {
                        hex.push(chars.next()?);
                    }
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                }
                other => out.push(other),
            }
        } else {
            out.push(c);
        }
    }
    None
}

fn extract_json_number(obj: &str, key: &str) -> Option<f32> {
    let start = obj.find(key)? + key.len();
    let rest = obj[start..].trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != 'e' && c != 'E' && c != '+')
        .unwrap_or(rest.len());
    rest[..end].parse::<f32>().ok()
}

fn extract_json_box(obj: &str) -> Option<(f32, f32, f32, f32)> {
    let start = obj.find("\"box\":")? + "\"box\":".len();
    let rest = &obj[start..];
    let end = rest.find("]]").map(|p| p + 2).unwrap_or(rest.len());
    let nums: Vec<f32> = rest[..end]
        .split(|c: char| !c.is_ascii_digit() && c != '-' && c != '.')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f32>().ok())
        .collect();
    if nums.len() < 8 {
        return None;
    }
    let mut x0 = f32::INFINITY;
    let mut y0 = f32::INFINITY;
    let mut x1 = f32::NEG_INFINITY;
    let mut y1 = f32::NEG_INFINITY;
    for pair in nums.as_chunks::<2>().0 {
        x0 = x0.min(pair[0]);
        y0 = y0.min(pair[1]);
        x1 = x1.max(pair[0]);
        y1 = y1.max(pair[1]);
    }
    Some((x0.max(0.0), y0.max(0.0), x1.max(0.0), y1.max(0.0)))
}

/// 将同行横向拆开的文本框按阅读顺序合并（纵中心重合并排的保留列距，并保留原图外框用于点击复制）。
fn group_rapidocr_lines(mut boxes: Vec<RapidBox>) -> Vec<RecognizedLine> {
    if boxes.is_empty() {
        return Vec::new();
    }
    // 先按中心 Y 粗排
    boxes.sort_by(|a, b| {
        let ay = (a.rect.1 + a.rect.3) * 0.5;
        let by = (b.rect.1 + b.rect.3) * 0.5;
        ay.total_cmp(&by).then_with(|| a.rect.0.total_cmp(&b.rect.0))
    });

    let mut rows: Vec<Vec<RapidBox>> = Vec::new();
    for b in boxes {
        let bh = (b.rect.3 - b.rect.1).max(8.0);
        let bcy = (b.rect.1 + b.rect.3) * 0.5;
        if let Some(last_row) = rows.last_mut() {
            let first = &last_row[0];
            let fh = (first.rect.3 - first.rect.1).max(8.0);
            let fcy = (first.rect.1 + first.rect.3) * 0.5;
            if (bcy - fcy).abs() <= fh.min(bh) * 0.55 {
                last_row.push(b);
                continue;
            }
        }
        rows.push(vec![b]);
    }

    let mut out = Vec::with_capacity(rows.len());
    for mut row in rows {
        row.sort_by(|a, b| a.rect.0.total_cmp(&b.rect.0));
        let mut smart = String::new();
        let mut x0 = f32::INFINITY;
        let mut y0 = f32::INFINITY;
        let mut x1 = 0.0_f32;
        let mut y1 = 0.0_f32;
        let mut prev_x1: Option<f32> = None;
        let mut row_h = 12.0_f32;
        for b in &row {
            let _ = b.score;
            let h = (b.rect.3 - b.rect.1).max(8.0);
            row_h = row_h.max(h);
            if let Some(px1) = prev_x1 {
                let gap = b.rect.0 - px1;
                if gap >= row_h * 1.4 {
                    smart.push_str("  ");
                } else if gap > row_h * 0.2 {
                    smart.push(' ');
                }
            }
            smart.push_str(b.text.trim());
            prev_x1 = Some(b.rect.2);
            x0 = x0.min(b.rect.0);
            y0 = y0.min(b.rect.1);
            x1 = x1.max(b.rect.2);
            y1 = y1.max(b.rect.3);
        }
        let raw = smart.clone();
        if !smart.trim().is_empty() {
            out.push(RecognizedLine {
                smart,
                raw,
                rect: (x0, y0, x1, y1),
            });
        }
    }
    out
}

/// 完整智能识别流程：优先 PP-OCRv4 高精度引擎，自动回退增强版 Windows 系统 OCR。
fn recognize(path: &str, engine_kind: OcrEngineKind, lang_tag: &str) -> Result<OcrOutput> {
    if engine_kind == OcrEngineKind::RapidOcr {
        if let Some(ocr_dir) = find_rapidocr_dir() {
            match recognize_rapidocr(path, &ocr_dir) {
                Ok(out) => return Ok(out),
                Err(_) => {
                    // 异常时自动平滑回退到 Windows 系统 OCR，不让用户卡死
                }
            }
        }
    }

    let _ = windows::core::init_mta();
    let img = image::open(path).context("打开图片失败")?.to_rgba8();
    let (engine, lang_used) = create_engine(lang_tag)?;

    let is_dark = mean_luma(&img) < 122.0;
    let prep1 = preprocess_rgba(&img, is_dark);
    let lines1 = run_engine_once(&engine, &prep1)?;
    let score1 = score_lines(&lines1);

    if score1 < 8 && img.width() >= 64 && img.height() >= 24 {
        let prep2 = preprocess_rgba(&img, !is_dark);
        if let Ok(lines2) = run_engine_once(&engine, &prep2) {
            if score_lines(&lines2) > score1 {
                return Ok(OcrOutput {
                    lines: lines2,
                    engine_label: format!("Windows OCR ({lang_used})"),
                });
            }
        }
    }

    Ok(OcrOutput {
        lines: lines1,
        engine_label: format!("Windows OCR ({lang_used})"),
    })
}

/// 基于词框几何的智能行拼合：消除 Windows OCR 在汉字之间插入的多余空格，同时保留英文词距和表格列距。
fn join_words_smart(words: &[(String, f32, f32, f32, f32)]) -> String {
    let mut out = String::new();
    let mut prev_box: Option<(f32, f32, f32, f32)> = None;
    let mut prev_last_char: Option<char> = None;

    for (text, x0, y0, x1, y1) in words {
        let first_char = text.chars().next();
        if let (Some((_, py0, px1, py1)), Some(prev_c), Some(next_c)) =
            (prev_box, prev_last_char, first_char)
        {
            let h = ((py1 - py0).max(y1 - y0)).max(8.0);
            let gap = x0 - px1;
            let wide_col = gap >= h * 1.6;
            let both_cjk_side = is_cjk_or_punct(prev_c) || is_cjk_or_punct(next_c);
            if wide_col {
                out.push_str("  ");
            } else if both_cjk_side && gap < h * 0.65 {
                // 相邻中文/中文标点之间直接无缝拼接
            } else if gap > h * 0.12 || (!both_cjk_side) {
                out.push(' ');
            }
        }
        out.push_str(text);
        prev_box = Some((*x0, *y0, *x1, *y1));
        prev_last_char = text.chars().last();
    }
    tighten_cjk_spaces(&out)
}

fn tighten_cjk_spaces(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev: Option<char> = None;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == ' ' {
            let next_c = chars.peek().copied();
            // 保留连续双空格（表格/对齐列）
            let is_double_space = prev == Some(' ') || next_c == Some(' ');
            if !is_double_space {
                let prev_cjk = prev.map(is_cjk_or_punct).unwrap_or(false);
                let next_cjk = next_c.map(is_cjk_or_punct).unwrap_or(false);
                if prev_cjk && next_cjk {
                    continue;
                }
            }
        }
        out.push(ch);
        prev = Some(ch);
    }
    out
}

fn relayout(lines: &[RecognizedLine], mode: Layout) -> String {
    match mode {
        Layout::Smart => lines
            .iter()
            .map(|l| l.smart.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Layout::Raw => lines
            .iter()
            .map(|l| l.raw.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Layout::Para => {
            let mut out = String::new();
            for line in lines {
                let t = line.smart.trim();
                if t.is_empty() {
                    continue;
                }
                if out.is_empty() {
                    out.push_str(t);
                    continue;
                }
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
            }
            out
        }
    }
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3000..=0x303F | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF
    )
}

fn is_cjk_or_punct(c: char) -> bool {
    is_cjk(c) || "，。！？；：、“”‘’（）【】《》—…·".contains(c)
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
        SetClipboardData(13, h);
        CloseClipboard();
        true
    }
}

// ---------------------------------------------------------------- OCR 窗口界面

struct OcrApp {
    path: PathBuf,
    owned_temp: bool,
    colors: OcrColors,
    texture: Option<egui::TextureHandle>,
    image_size: (u32, u32),
    lines: Vec<RecognizedLine>,
    text: String,
    mode: Layout,
    has_rapidocr: bool,
    engine: OcrEngineKind,
    langs: Vec<LangOption>,
    selected_lang: String,
    show_boxes: bool,
    busy: bool,
    rx: Option<Receiver<Result<OcrOutput>>>,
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
        let has_rapidocr = find_rapidocr_dir().is_some();
        let engine = if has_rapidocr {
            OcrEngineKind::RapidOcr
        } else {
            OcrEngineKind::WindowsOcr
        };
        let langs = available_languages();
        let mut app = Self {
            path,
            owned_temp,
            colors,
            texture: None,
            image_size: (0, 0),
            lines: Vec::new(),
            text: String::new(),
            mode: Layout::Smart,
            has_rapidocr,
            engine,
            langs,
            selected_lang: "auto".to_owned(),
            show_boxes: true,
            busy: true,
            rx: None,
            status: format!("正在使用 {} 识别…", engine.label()),
            error: None,
            first_frame: true,
        };
        app.start();
        app
    }

    fn start(&mut self) {
        let path = self.path.to_string_lossy().to_string();
        let engine = self.engine;
        let lang = self.selected_lang.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(recognize(&path, engine, &lang));
        });
        self.rx = Some(rx);
        self.busy = true;
        self.status = format!("正在使用 {} 识别…", engine.label());
        self.error = None;
    }

    fn load_preview(&mut self, ctx: &egui::Context) {
        if self.texture.is_some() {
            return;
        }
        let Ok(img) = image::open(&self.path) else {
            return;
        };
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        self.image_size = (w, h);
        let color_img =
            egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw());
        self.texture = Some(ctx.load_texture("shot", color_img, egui::TextureOptions::LINEAR));
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        match rx.try_recv() {
            Ok(Ok(out)) => {
                self.lines = out.lines;
                self.text = relayout(&self.lines, self.mode);
                let words = self.text.chars().filter(|c| !c.is_whitespace()).count();
                self.status = format!(
                    "识别完成 · {} 行 · {} 字 · {}",
                    self.lines.len(),
                    words,
                    out.engine_label
                );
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

    fn copy_source_image(&mut self) {
        let path_str = self.path.to_string_lossy().into_owned();
        match clippin_core::clipboard::write_image_file(&path_str) {
            Ok(()) => self.status = "已复制原图到剪贴板".to_owned(),
            Err(err) => self.error = Some(format!("复制原图失败：{err}")),
        }
    }

    fn save_source_image(&mut self) {
        let name = self
            .path
            .file_stem()
            .map(|s| format!("{}.png", s.to_string_lossy()))
            .unwrap_or_else(|| "clippin_ocr.png".to_owned());
        let Some(target) = pick_img_save_path(&name) else {
            return;
        };
        let is_jpg = target
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
        let is_bmp = target
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("bmp"));
        let res: Result<()> = if is_jpg {
            image::open(&self.path)
                .context("读取原图失败")
                .and_then(|img| img.to_rgb8().save(&target).context("写入 JPG 失败"))
        } else if is_bmp {
            image::open(&self.path)
                .context("读取原图失败")
                .and_then(|img| img.to_rgb8().save(&target).context("写入 BMP 失败"))
        } else {
            std::fs::copy(&self.path, &target)
                .map(|_| ())
                .context("复制 PNG 失败")
        };
        match res {
            Ok(()) => self.status = format!("原图已保存到 {}", target.display()),
            Err(err) => self.error = Some(format!("保存原图失败：{err:#}")),
        }
    }

    fn pin_source_image(&mut self) {
        let exe = clippin_core::paths::sibling_exe("clippin-pin");
        if !exe.exists() {
            self.error = Some("找不到 clippin-pin.exe".to_owned());
            return;
        }
        // 复制到独立 pins 目录，避免 OCR 临时图在关闭时被删导致贴图文件失效
        let dir = clippin_core::paths::pins_dir();
        let _ = std::fs::create_dir_all(&dir);
        let now = clippin_core::timefmt::now();
        let dst = dir.join(format!(
            "pin_{}_{}_{}.png",
            now.date(),
            now.time(),
            std::process::id()
        ));
        let launch_path = if std::fs::copy(&self.path, &dst).is_ok() {
            dst
        } else {
            self.path.clone()
        };
        match std::process::Command::new(exe).arg(&launch_path).spawn() {
            Ok(_) => self.status = "已将原图贴到屏幕".to_owned(),
            Err(err) => self.error = Some(format!("贴图启动失败：{err}")),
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

        ui.painter().rect_filled(ui.max_rect(), 0.0, c.bg);

        // ------------------------------------------------------------ 顶栏
        egui::Panel::top("head")
            .frame(
                egui::Frame::new()
                    .fill(c.card)
                    .inner_margin(egui::Margin::symmetric(14, 9)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(IconId::Ocr.code().to_string())
                            .font(egui::FontId::new(
                                18.0,
                                egui::FontFamily::Name(clippin_ui_kit::ICON_FAMILY.into()),
                            ))
                            .color(c.accent),
                    );
                    ui.label(
                        egui::RichText::new("文字识别")
                            .size(15.0)
                            .strong()
                            .color(c.text),
                    );
                    ui.add_space(4.0);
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
                            ui.label(egui::RichText::new(&self.status).size(12.0).color(badge_fg));
                        });
                    if self.busy {
                        ui.spinner();
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let close = egui::Button::new(icon_text(
                            action(ActionId::Close).icon,
                            action(ActionId::Close).label(is_en()),
                            12.5,
                            c.text,
                        ))
                        .fill(c.bg)
                        .stroke(egui::Stroke::new(1.0, c.line))
                        .corner_radius(egui::CornerRadius::same(7))
                        .min_size(egui::vec2(64.0, 28.0));
                        if ui.add(close).on_hover_text(tr("关闭（Esc）", "Close (Esc)")).clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }

                        // 引擎切换（PP-OCRv4 高精度 / Windows 系统 OCR）
                        if self.has_rapidocr {
                            let prev_eng = self.engine;
                            egui::ComboBox::from_id_salt("ocr-engine")
                                .selected_text(egui::RichText::new(self.engine.label()).size(12.0))
                                .width(136.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.engine,
                                        OcrEngineKind::RapidOcr,
                                        OcrEngineKind::RapidOcr.label(),
                                    );
                                    ui.selectable_value(
                                        &mut self.engine,
                                        OcrEngineKind::WindowsOcr,
                                        OcrEngineKind::WindowsOcr.label(),
                                    );
                                });
                            if self.engine != prev_eng {
                                self.start();
                            }
                        }

                        // Windows OCR 语言选择下拉（切换到系统引擎时显示）
                        if self.engine == OcrEngineKind::WindowsOcr {
                            let cur_label = self
                                .langs
                                .iter()
                                .find(|l| l.tag.eq_ignore_ascii_case(&self.selected_lang))
                                .map(|l| l.display.as_str())
                                .unwrap_or("自动（优先中文）");
                            let prev_lang = self.selected_lang.clone();
                            egui::ComboBox::from_id_salt("ocr-lang")
                                .selected_text(egui::RichText::new(cur_label).size(12.0))
                                .width(140.0)
                                .show_ui(ui, |ui| {
                                    for lang in &self.langs {
                                        ui.selectable_value(
                                            &mut self.selected_lang,
                                            lang.tag.clone(),
                                            &lang.display,
                                        );
                                    }
                                });
                            if self.selected_lang != prev_lang {
                                self.start();
                            }
                        }
                    });
                });
            });

        // ------------------------------------------------------------ 底栏
        egui::Panel::bottom("foot")
            .frame(
                egui::Frame::new()
                    .fill(c.card)
                    .stroke(egui::Stroke::new(1.0, c.line))
                    .inner_margin(egui::Margin::symmetric(14, 9)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(tr("排版", "Layout")).size(12.0).color(c.dim));
                    egui::Frame::new()
                        .fill(c.bg)
                        .stroke(egui::Stroke::new(1.0, c.line))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                for mode in [Layout::Smart, Layout::Para, Layout::Raw] {
                                    let on = self.mode == mode;
                                    let btn = egui::Button::new(
                                        egui::RichText::new(mode.label())
                                            .size(12.0)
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
                            tr("复制全部", "Copy All"),
                            12.5,
                            on_accent,
                        ))
                        .fill(c.accent)
                        .stroke(egui::Stroke::NONE)
                        .corner_radius(egui::CornerRadius::same(7))
                        .min_size(egui::vec2(92.0, Metrics::HIT_MIN));
                        if ui.add(copy).on_hover_text(tr("复制全部识别结果", "Copy all recognized text")).clicked()
                            && set_clipboard(&self.text)
                        {
                            self.status = tr("已复制全部文本到剪贴板", "All text copied to clipboard").to_owned();
                        }
                        if ui
                            .add(
                                egui::Button::new(icon_text(
                                    action(ActionId::SaveAs).icon,
                                    tr("保存 txt", "Save TXT"),
                                    12.5,
                                    c.text,
                                ))
                                .fill(c.bg)
                                .stroke(egui::Stroke::new(1.0, c.line))
                                .corner_radius(egui::CornerRadius::same(7))
                                .min_size(egui::vec2(92.0, Metrics::HIT_MIN)),
                            )
                            .clicked()
                        {
                            self.save_txt();
                        }
                        if ui
                            .add(
                                egui::Button::new(icon_text(
                                    IconId::Reload,
                                    tr("重新识别", "Re-run OCR"),
                                    12.5,
                                    c.text,
                                ))
                                .fill(c.bg)
                                .stroke(egui::Stroke::new(1.0, c.line))
                                .corner_radius(egui::CornerRadius::same(7))
                                .min_size(egui::vec2(92.0, Metrics::HIT_MIN)),
                            )
                            .clicked()
                        {
                            self.start();
                        }
                    });
                });
            });

        // ------------------------------------------------------------ 中央双栏（严格竖排容器，彻底根治右侧错位）
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(egui::Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ui, |ui| {
                let avail = ui.available_size();
                let gap = 12.0;
                let left_w = ((avail.x - gap) * 0.46).max(220.0);
                let right_w = (avail.x - gap - left_w).max(240.0);
                let body_h = avail.y.max(160.0);

                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;

                    // 左栏：原图预览 + 可交互点击复制单行框
                    ui.allocate_ui_with_layout(
                        egui::vec2(left_w, body_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            egui::Frame::new()
                                .fill(c.card)
                                .stroke(egui::Stroke::new(1.0, c.line))
                                .corner_radius(egui::CornerRadius::same(10))
                                .inner_margin(egui::Margin::same(10))
                                .show(ui, |ui| {
                                    ui.vertical(|ui| {
                                        ui.set_width((left_w - 22.0).max(160.0));
                                        ui.set_height((body_h - 22.0).max(120.0));
                                        ui.horizontal(|ui| {
                                            let img_info = if self.image_size.0 > 0 {
                                                if is_en() {
                                                    format!(
                                                        "Image · {}×{}",
                                                        self.image_size.0, self.image_size.1
                                                    )
                                                } else {
                                                    format!(
                                                        "原图 · {}×{}",
                                                        self.image_size.0, self.image_size.1
                                                    )
                                                }
                                            } else {
                                                tr("原图预览", "Image Preview").to_owned()
                                            };
                                            ui.label(
                                                egui::RichText::new(img_info)
                                                    .size(12.0)
                                                    .color(c.dim),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.spacing_mut().item_spacing.x = 4.0;
                                                    ui.checkbox(&mut self.show_boxes, tr("标注框", "Boxes"));
                                                    let mini = |ui: &mut egui::Ui,
                                                                ic: IconId,
                                                                txt: &str,
                                                                tip: &str| {
                                                        ui.add(
                                                            egui::Button::new(icon_text(
                                                                ic, txt, 11.5, c.text,
                                                            ))
                                                            .fill(c.bg)
                                                            .stroke(egui::Stroke::new(1.0, c.line))
                                                            .corner_radius(egui::CornerRadius::same(6))
                                                            .min_size(egui::vec2(0.0, 24.0)),
                                                        )
                                                        .on_hover_text(tip)
                                                        .clicked()
                                                    };
                                                    if mini(ui, IconId::PinWindow, tr("贴图", "Pin"), tr("把这张截图贴到桌面最上层", "Pin this screenshot on screen")) {
                                                        self.pin_source_image();
                                                    }
                                                    if mini(ui, IconId::Save, tr("保存", "Save"), tr("将这张截图另存为图片文件", "Save screenshot as image file")) {
                                                        self.save_source_image();
                                                    }
                                                    if mini(ui, IconId::Copy, tr("复制图", "Copy Img"), tr("将这张截图复制到剪贴板", "Copy screenshot to clipboard")) {
                                                        self.copy_source_image();
                                                    }
                                                },
                                            );
                                        });
                                        let (div, _) = ui.allocate_exact_size(
                                            egui::vec2(ui.available_width(), 1.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().rect_filled(div, 0.0, c.line);
                                        ui.add_space(6.0);

                                        let preview_size = ui.available_size();
                                        let (preview_box, _) = ui.allocate_exact_size(
                                            preview_size,
                                            egui::Sense::hover(),
                                        );
                                        if let Some(tex) = &self.texture {
                                            let native = tex.resolution_vec2();
                                            let k = (preview_box.width() / native.x.max(1.0))
                                                .min(preview_box.height() / native.y.max(1.0))
                                                .min(1.0);
                                            let size = native * k;
                                            let dst = egui::Rect::from_center_size(
                                                preview_box.center(),
                                                size,
                                            );
                                            ui.painter().with_clip_rect(preview_box).image(
                                                tex.id(),
                                                dst,
                                                egui::Rect::from_min_max(
                                                    egui::pos2(0.0, 0.0),
                                                    egui::pos2(1.0, 1.0),
                                                ),
                                                egui::Color32::WHITE,
                                            );
                                            // 叠加可交互识别行框：悬停高亮、单击直接复制单行
                                            if self.show_boxes
                                                && self.image_size.0 > 0
                                                && self.image_size.1 > 0
                                            {
                                                let sx = dst.width() / self.image_size.0 as f32;
                                                let sy = dst.height() / self.image_size.1 as f32;
                                                let mut clicked_line: Option<String> = None;
                                                for (idx, line) in self.lines.iter().enumerate() {
                                                    let (x0, y0, x1, y1) = line.rect;
                                                    if x1 <= x0 || y1 <= y0 {
                                                        continue;
                                                    }
                                                    let lr = egui::Rect::from_min_max(
                                                        egui::pos2(
                                                            dst.left() + x0 * sx,
                                                            dst.top() + y0 * sy,
                                                        ),
                                                        egui::pos2(
                                                            dst.left() + x1 * sx,
                                                            dst.top() + y1 * sy,
                                                        ),
                                                    )
                                                    .intersect(dst);
                                                    let resp = ui
                                                        .interact(
                                                            lr,
                                                            ui.scope_id().with(("ocr-line", idx)),
                                                            egui::Sense::click(),
                                                        )
                                                        .on_hover_text(format!(
                                                            "单击复制此行：\n{}",
                                                            line.smart
                                                        ));
                                                    let hot = resp.hovered();
                                                    let fill = if hot {
                                                        c.accent.gamma_multiply(0.26)
                                                    } else {
                                                        c.accent.gamma_multiply(0.10)
                                                    };
                                                    let stroke_col = if hot {
                                                        c.accent
                                                    } else {
                                                        c.accent.gamma_multiply(0.45)
                                                    };
                                                    ui.painter().rect_filled(lr, 3.0, fill);
                                                    ui.painter().rect_stroke(
                                                        lr,
                                                        3.0,
                                                        egui::Stroke::new(1.0, stroke_col),
                                                        egui::StrokeKind::Inside,
                                                    );
                                                    if resp.clicked() {
                                                        clicked_line = Some(line.smart.clone());
                                                    }
                                                }
                                                if let Some(txt) = clicked_line {
                                                    if set_clipboard(&txt) {
                                                        let short: String =
                                                            txt.chars().take(18).collect();
                                                        self.status = format!("已复制单行：{short}");
                                                    }
                                                }
                                            }
                                        } else {
                                            ui.painter().text(
                                                preview_box.center(),
                                                egui::Align2::CENTER_CENTER,
                                                "载入预览…",
                                                egui::FontId::proportional(13.0),
                                                c.dim,
                                            );
                                        }
                                    });
                                });
                        },
                    );

                    // 右栏：独立竖排识别结果编辑卡片（彻底避免横向挤压溢出）
                    ui.allocate_ui_with_layout(
                        egui::vec2(right_w, body_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            egui::Frame::new()
                                .fill(c.card)
                                .stroke(egui::Stroke::new(1.0, c.line))
                                .corner_radius(egui::CornerRadius::same(10))
                                .inner_margin(egui::Margin::same(10))
                                .show(ui, |ui| {
                                    ui.vertical(|ui| {
                                        ui.set_width((right_w - 22.0).max(180.0));
                                        ui.set_height((body_h - 22.0).max(120.0));
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                egui::RichText::new(tr(
                                                    "识别结果（可直接编辑）",
                                                    "Recognized Text (Editable)",
                                                ))
                                                .size(12.0)
                                                .color(c.dim),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        egui::RichText::new(if is_en() {
                                                            format!(
                                                                "{} chars",
                                                                self.text.chars().count()
                                                            )
                                                        } else {
                                                            format!(
                                                                "{} 字符",
                                                                self.text.chars().count()
                                                            )
                                                        })
                                                        .size(11.5)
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
                                        ui.add_space(6.0);

                                        if let Some(err) = &self.error {
                                            ui.label(
                                                egui::RichText::new(err)
                                                    .size(12.5)
                                                    .color(c.danger),
                                            );
                                            ui.add_space(4.0);
                                        }

                                        let editor_h = ui.available_height().max(80.0);
                                        egui::ScrollArea::vertical()
                                            .auto_shrink([false, false])
                                            .max_height(editor_h)
                                            .show(ui, |ui| {
                                                ui.add_sized(
                                                    [ui.available_width(), editor_h],
                                                    egui::TextEdit::multiline(&mut self.text)
                                                        .frame(egui::Frame::NONE)
                                                        .font(egui::FontId::proportional(14.0))
                                                        .text_color(c.text)
                                                        .hint_text(if self.busy {
                                                            tr("正在识别图片中的文字…", "Recognizing text…")
                                                        } else {
                                                            tr(
                                                                "未识别到文字（可尝试切换右上角语言或重新识别）",
                                                                "No text detected (try switching language or re-running OCR)",
                                                            )
                                                        }),
                                                );
                                            });
                                    });
                                });
                        },
                    );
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

fn pick_img_save_path(default_name: &str) -> Option<PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetSaveFileNameW, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let mut buf = vec![0u16; 1024];
    for (i, c) in default_name.encode_utf16().take(buf.len() - 1).enumerate() {
        buf[i] = c;
    }
    let filter: Vec<u16> = "PNG 图片 (*.png)\0*.png\0JPG 图片 (*.jpg)\0*.jpg\0BMP 图片 (*.bmp)\0*.bmp\0所有文件 (*.*)\0*.*\0"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let def_ext: Vec<u16> = "png".encode_utf16().chain(std::iter::once(0)).collect();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_join_words_smart_removes_cjk_gaps_and_keeps_english_and_columns() {
        let words = vec![
            ("你".into(), 0.0, 0.0, 14.0, 16.0),
            ("好".into(), 16.0, 0.0, 30.0, 16.0),
            ("ClipPin".into(), 34.0, 0.0, 90.0, 16.0),
            ("v0.4".into(), 96.0, 0.0, 126.0, 16.0),
            ("完成".into(), 170.0, 0.0, 200.0, 16.0),
        ];
        assert_eq!(join_words_smart(&words), "你好ClipPin v0.4  完成");
    }

    #[test]
    fn ocr_preprocess_upscales_inverts_dark_and_adds_quiet_padding() {
        let dark = RgbaImage::from_pixel(100, 40, Rgba([20, 22, 26, 255]));
        assert!(mean_luma(&dark) < 122.0);
        let prep = preprocess_rgba(&dark, true);
        assert_eq!(prep.scale, 3.0);
        assert_eq!(prep.width, 300 + OCR_PAD * 2);
        assert_eq!(prep.height, 120 + OCR_PAD * 2);
        // 角落留白应为纯白
        assert_eq!(&prep.bgra[0..4], &[255, 255, 255, 255]);
        // 反色后内部暗底变为浅底
        let center_idx = ((prep.height / 2) * prep.width + prep.width / 2) as usize * 4;
        assert!(prep.bgra[center_idx] > 200);
    }

    #[test]
    fn ocr_rapidocr_json_parses_utf8_escapes_filters_icons_and_merges_same_row() {
        let sample = r#"{"code":100,"data":[{"box":[[20,10],[120,10],[120,30],[20,30]],"score":0.99,"text":"D:\\dist\\ClipPin"},{"box":[[140,11],[200,11],[200,31],[140,31]],"score":0.97,"text":"v0.4.0"},{"box":[[5,5],[12,5],[12,12],[5,12]],"score":0.30,"text":"?"},{"box":[[20,50],[120,50],[120,70],[20,70]],"score":0.98,"text":"区域截图"}]}"#;
        let boxes = parse_rapidocr_json(sample).unwrap();
        assert_eq!(boxes.len(), 3, "低置信度单字符图标噪点应被过滤");
        assert_eq!(boxes[0].text, r"D:\dist\ClipPin");
        let lines = group_rapidocr_lines(boxes);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].smart, r"D:\dist\ClipPin v0.4.0");
        assert_eq!(lines[1].smart, "区域截图");
    }
}
