use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::paths;

/// 配置文件读取结果：首次启动 / 命中有效配置 / 内容不可读或不合法。
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum ConfigLoad {
    /// 文件不存在：只有这种情况才允许初始化并写入默认配置。
    FirstRun,
    Loaded(Config),
    /// 读取、解码、解析或取值范围校验失败：原文件必须原样保留。
    Invalid(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// 打开历史面板的热键。只支持 Ctrl / Shift / Alt / Win + 字母、数字、F1-F12。
    pub hotkey: String,
    /// 截图热键。
    pub capture_hotkey: String,
    /// 剪贴板「直接搜索」热键：呼出面板并立刻展开搜索框。
    pub search_hotkey: String,
    /// 历史条数上限（不含置顶）。
    pub max_items: usize,
    /// 保留天数。
    pub max_days: i64,
    /// 单条文本入库上限（KB），超出只存前 max_text_kb。
    pub max_text_kb: usize,
    /// 命中敏感内容（私钥/云密钥/JWT）时不入库。
    pub skip_sensitive: bool,
    /// 严格来源模式：来源应用未知时也不记录。
    pub privacy_strict: bool,
    /// 排除的来源应用（逗号/分号分隔，大小写不敏感，可省略 .exe）。
    pub exclude_apps: String,
    /// 是否把图片也存进历史（关掉只留文字/文件，省磁盘）。
    pub store_images: bool,
    /// 截图完成后自动复制到剪贴板。
    pub capture_to_clipboard: bool,
    /// 截图完成后自动保存到 `save_dir`；false 则只在覆盖层里手动 Ctrl+S。
    pub capture_auto_save: bool,
    /// 截图保存目录，空 = `%USERPROFILE%\Pictures\ClipPin`。
    pub save_dir: String,
    /// 截图文件名模板，支持 {date} {time} {w} {h}；留空用默认。
    pub save_filename: String,
    /// 保存成功后弹托盘气泡提示（点一下能打开文件）。
    pub notify_after_capture: bool,
    /// 保存成功后把文件路径写进剪贴板（截图→聊天窗口粘贴路径的常用流程）。
    pub copy_path_after_save: bool,
    /// 保存格式：png / jpg。
    pub image_format: String,
    /// jpg 质量（1-100）。
    pub jpg_quality: u8,
    /// 截图时是否包含系统鼠标指针。
    pub include_cursor: bool,
    /// 覆盖层未选中区域的遮罩浓度（0-0.9）。
    pub overlay_dim: f32,
    /// 历史库图片的最长边上限（像素），超了降到该值再入库；0 = 不限制。
    pub image_max_px: u32,
    /// 表情包导入时的最长边（px），超过就等比缩小。
    pub emoji_max_px: u32,
    /// 导入表情包时是否自动压缩（关掉就原样存）。
    pub emoji_auto_compress: bool,
    /// 截图工具栏「★ → 存到收藏夹」的落盘目录；空 = 图片目录下的 ClipPin\收藏。
    pub collect_dir: String,
    /// 面板字号（px）。
    pub panel_font_size: f32,
    pub theme: String,
    pub start_with_windows: bool,
    /// 面板窗口尺寸；0 = 用内置默认（480×460）。用户拖过窗口后自动写回。
    pub panel_w: f32,
    pub panel_h: f32,
    /// 列表显示方式：`list`（一行一条）/ `card`（卡片，图片直接预览）。
    pub panel_view: String,
    /// 面板内快捷键（egui 侧解析，支持 Enter / Delete / Esc / 字母数字 / F1-F12 + 修饰键）。
    pub key_paste: String,
    pub key_copy: String,
    pub key_pin: String,
    pub key_delete: String,
    pub key_close: String,
    /// 截图覆盖层内快捷键（Win32 侧用 `parse_combo` 解析，键名同 VK 名称）。
    pub key_shot_confirm: String,
    pub key_shot_copy: String,
    pub key_shot_save: String,
    pub key_shot_pin: String,
    pub key_shot_scroll: String,
    pub key_shot_undo: String,
    pub key_shot_redo: String,
    pub key_shot_back: String,
    pub key_shot_close: String,
    /// 截图动作方案：`legacy`（0.2 原习惯）或 `quick`（快捷截图方案）。
    /// 旧配置文件没有这个字段时按 legacy 迁移并保留已有自定义键。
    pub shot_profile: String,
    /// 快速保存（新方案 Ctrl+Shift+S）；空 = 未绑定（原版默认不绑定）。
    pub key_shot_quick_save: String,
    /// 识别文字（新方案 Shift+C）；空 = 未绑定。
    pub key_shot_ocr: String,
    /// 当前屏 / 虚拟桌面（新方案 Ctrl+A）；空 = 未绑定。
    pub key_shot_screen: String,
    /// 切换方案前的绑定备份（`action=key` 行），用于「恢复原方案」；空 = 无备份。
    pub shot_bindings_prev: String,
    /// 截图工具栏按钮：逗号分隔的 key，顺序即显示顺序，未列出的按钮隐藏。
    /// 空 = 使用 `TOOLBAR_ITEM_DEFAULT`（全部按钮，按推荐顺序）。
    pub shot_toolbar_items: String,
    /// 是否允许快捷键同时启动多个重叠截图窗口（默认 false：单实例防误触重叠）。
    pub allow_multi_capture: bool,
    /// 截图工具栏常驻 5 色快捷调色板（逗号分隔 #RRGGBB）。
    pub shot_colors: String,
    /// 截图文字标注常用字体列表（逗号分隔 Windows 字体族名，可在设置中从本机所有字体勾选）。
    pub shot_fonts: String,
    /// 剪贴板悬浮放大预览触发方式：`alt`（悬停+Alt / Space）、`space`（Space 开关）、`hover`（悬停自动）、`off`（关闭）。
    pub preview_trigger: String,
    /// 旧版单选样式字段（保留向下兼容；新版由 `image_info_fields` 多选控制）。
    pub image_title_style: String,
    /// 剪贴板截图显示信息多选（2~3 项，逗号分隔）：
    /// 可选 `daily_seq`（每日自动编号 截图1/2…）、`time`（精确时间）、`dims`（分辨率）、`source`（来源应用）、`size`（文件大小）、`ratio`（画幅比例）。
    pub image_info_fields: String,
    /// 剪贴板面板切换与过渡动画开关（默认开启，仅在交互瞬间重绘，静止零开销）。
    pub panel_animations: bool,
    /// 自定义主题强调色（#RRGGBB；空 = 使用默认主题蓝）。
    pub theme_accent: String,
    /// 剪贴板自定义纯色背景（#RRGGBB；空 = 跟随浅色/深色主题默认底色）。
    pub panel_bg_color: String,
    /// 剪贴板窗口整体不透明度（55..=100%，默认 96%）。
    pub panel_opacity: u8,
    /// 剪贴板自定义图片背景路径（PNG/JPG/WebP；空 = 不使用背景图）。
    pub panel_bg_image: String,
    /// 自定义图片背景显现度（5..=85%，默认 28%，自动叠加保护遮罩确保文字高对比度）。
    pub panel_bg_image_opacity: u8,
    /// 界面语言：`zh`（简体中文）/ `en`（English）。
    pub language: String,
}

/// 截图工具栏可用的按钮 key（稳定标识，设置页与覆盖层共用）。
pub const TOOLBAR_ITEM_KEYS: [&str; 23] = [
    "move",
    "rect",
    "ellipse",
    "spotlight",
    "pen",
    "highlight",
    "arrow",
    "text",
    "number",
    "mosaic",
    "eraser",
    "picker",
    "sticker",
    "undo",
    "redo",
    "scroll",
    "ocr",
    "pin",
    "save",
    "close",
    "copy",
    "collect_emoji",
    "collect_folder",
];

/// 默认按钮顺序：全部显示（对齐 PixPin 布局顺序）。
pub const TOOLBAR_ITEM_DEFAULT: &str = "move,rect,ellipse,spotlight,pen,highlight,arrow,text,number,mosaic,eraser,picker,sticker,undo,redo,scroll,ocr,pin,save,close,copy,collect_emoji,collect_folder";

/// 工具栏按钮的名称（跟随当前界面语言；core 不依赖任何 UI crate）。
pub fn toolbar_item_label(key: &str) -> &'static str {
    use crate::i18n::tr;
    match key {
        "move" => tr("移动选区", "Move Selection"),
        "rect" => tr("矩形", "Rectangle"),
        "ellipse" => tr("椭圆", "Ellipse"),
        "spotlight" => tr("聚光灯", "Spotlight"),
        "arrow" => tr("箭头", "Arrow / Line"),
        "pen" => tr("画笔", "Pen"),
        "highlight" => tr("高亮", "Highlighter"),
        "mosaic" => tr("马赛克 / 模糊", "Mosaic / Blur"),
        "eraser" => tr("橡皮擦", "Eraser"),
        "text" => tr("文字", "Text"),
        "number" => tr("序号", "Number"),
        "picker" => tr("取色", "Color Picker"),
        "sticker" => tr("表情贴纸", "Sticker"),
        "undo" => tr("撤销", "Undo"),
        "redo" => tr("重做", "Redo"),
        "ocr" => tr("识别文字", "OCR Text"),
        "scroll" => tr("长截图", "Scroll Capture"),
        "pin" => tr("贴图", "Pin to Screen"),
        "save" => tr("另存为", "Save As"),
        "copy" => tr("复制", "Copy"),
        "close" => tr("关闭", "Close"),
        "collect_emoji" => tr("收藏到表情包", "Add to Emoji Library"),
        "collect_folder" => tr("存到收藏夹", "Save to Favorites"),
        _ => tr("未知", "Unknown"),
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: "Ctrl+Shift+V".to_string(),
            capture_hotkey: "Ctrl+Shift+A".to_string(),
            search_hotkey: "Ctrl+Shift+F".to_string(),
            max_items: 2000,
            max_days: 30,
            max_text_kb: 256,
            skip_sensitive: true,
            privacy_strict: false,
            exclude_apps: String::new(),
            store_images: true,
            capture_to_clipboard: true,
            capture_auto_save: false,
            save_dir: paths::pictures_dir().to_string_lossy().into_owned(),
            save_filename: "clippin_{date}_{time}".to_string(),
            notify_after_capture: true,
            copy_path_after_save: false,
            image_format: "png".to_string(),
            jpg_quality: 92,
            include_cursor: false,
            overlay_dim: 0.45,
            image_max_px: 4096,
            emoji_max_px: 256,
            emoji_auto_compress: true,
            collect_dir: paths::pictures_dir()
                .join("收藏")
                .to_string_lossy()
                .into_owned(),
            panel_font_size: 14.0,
            theme: "system".to_string(),
            start_with_windows: true,
            panel_w: 0.0,
            panel_h: 0.0,
            panel_view: "list".to_string(),
            key_paste: "Enter".to_string(),
            key_copy: "Ctrl+C".to_string(),
            key_pin: "Ctrl+P".to_string(),
            key_delete: "Delete".to_string(),
            key_close: "Esc".to_string(),
            key_shot_confirm: "Enter".to_string(),
            key_shot_copy: "Ctrl+C".to_string(),
            key_shot_save: "Ctrl+S".to_string(),
            // 全新安装默认采用“快捷截图”方案（005 之后的 0.3.0 行为）。
            key_shot_pin: "Ctrl+T".to_string(),
            key_shot_scroll: "L".to_string(),
            key_shot_undo: "Ctrl+Z".to_string(),
            key_shot_redo: "Ctrl+Y".to_string(),
            key_shot_back: "Backspace".to_string(),
            key_shot_close: "Esc".to_string(),
            shot_profile: "quick".to_string(),
            key_shot_quick_save: "Ctrl+Shift+S".to_string(),
            key_shot_ocr: "Shift+C".to_string(),
            key_shot_screen: "Ctrl+A".to_string(),
            shot_bindings_prev: String::new(),
            shot_toolbar_items: TOOLBAR_ITEM_DEFAULT.to_string(),
            allow_multi_capture: false,
            shot_colors: "#D64750,#EFA93F,#27966B,#155BD7,#626B7C".to_string(),
            shot_fonts: DEFAULT_SHOT_FONTS.to_string(),
            preview_trigger: "alt".to_string(),
            image_title_style: "time_size".to_string(),
            image_info_fields: DEFAULT_IMAGE_INFO_FIELDS.to_string(),
            panel_animations: true,
            theme_accent: String::new(),
            panel_bg_color: String::new(),
            panel_opacity: 96,
            panel_bg_image: String::new(),
            panel_bg_image_opacity: 28,
            language: "zh".to_string(),
        }
    }
}

pub const IMAGE_INFO_FIELD_KEYS: [&str; 6] = ["daily_seq", "time", "dims", "source", "size", "ratio"];
pub const DEFAULT_IMAGE_INFO_FIELDS: &str = "daily_seq,time,dims";

pub const DEFAULT_SHOT_FONTS: &str = "Microsoft YaHei UI,SimHei,SimSun,KaiTi,Consolas";

pub const DEFAULT_SHOT_PALETTE: [[u8; 3]; 5] = [
    [0xD6, 0x47, 0x50],
    [0xEF, 0xA9, 0x3F],
    [0x27, 0x96, 0x6B],
    [0x15, 0x5B, 0xD7],
    [0x62, 0x6B, 0x7C],
];

pub fn parse_hex_rgb(s: &str) -> Option<[u8; 3]> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some([
        u8::from_str_radix(&hex[0..2], 16).ok()?,
        u8::from_str_radix(&hex[2..4], 16).ok()?,
        u8::from_str_radix(&hex[4..6], 16).ok()?,
    ])
}

pub fn format_hex_rgb(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

impl Config {
    /// 解析截图工具栏 5 枚常驻快捷色；缺失或非法条目自动回退默认色。
    pub fn shot_palette(&self) -> [[u8; 3]; 5] {
        let mut out = DEFAULT_SHOT_PALETTE;
        for (i, part) in self.shot_colors.split([',', ';']).take(5).enumerate() {
            if let Some(rgb) = parse_hex_rgb(part) {
                out[i] = rgb;
            }
        }
        out
    }

    pub fn set_shot_palette(&mut self, palette: &[[u8; 3]; 5]) {
        self.shot_colors = palette
            .iter()
            .map(|c| format_hex_rgb(*c))
            .collect::<Vec<_>>()
            .join(",");
    }

    /// 解析文字标注常用字体列表（逗号分隔，去重，为空时回退默认 5 种常用字体）。
    pub fn shot_font_list(&self) -> Vec<String> {
        let raw = if self.shot_fonts.trim().is_empty() {
            DEFAULT_SHOT_FONTS
        } else {
            self.shot_fonts.as_str()
        };
        let mut out = Vec::new();
        for name in raw.split(',').map(str::trim) {
            if !name.is_empty() && !out.iter().any(|s: &String| s.eq_ignore_ascii_case(name)) {
                out.push(name.to_owned());
            }
        }
        if out.is_empty() {
            DEFAULT_SHOT_FONTS
                .split(',')
                .map(str::to_owned)
                .collect()
        } else {
            out
        }
    }

    pub fn set_shot_font_list(&mut self, fonts: &[String]) {
        let cleaned: Vec<String> = fonts
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        self.shot_fonts = if cleaned.is_empty() {
            DEFAULT_SHOT_FONTS.to_owned()
        } else {
            cleaned.join(",")
        };
    }

    /// 解析剪贴板截图显示信息多选字段（保序、去重、过滤非法项，始终保留 2~3 项，默认每日编号+时间+尺寸）。
    pub fn image_info_list(&self) -> Vec<String> {
        let raw = if self.image_info_fields.trim().is_empty() {
            DEFAULT_IMAGE_INFO_FIELDS
        } else {
            self.image_info_fields.as_str()
        };
        let mut out = Vec::new();
        for tok in raw.split([',', ';']).map(str::trim) {
            if IMAGE_INFO_FIELD_KEYS.contains(&tok) && !out.iter().any(|x: &String| x == tok) {
                out.push(tok.to_owned());
                if out.len() >= 3 {
                    break;
                }
            }
        }
        if out.len() < 2 {
            for def in DEFAULT_IMAGE_INFO_FIELDS.split(',') {
                if !out.iter().any(|x| x == def) {
                    out.push(def.to_owned());
                }
                if out.len() >= 2 {
                    break;
                }
            }
        }
        out
    }

    pub fn set_image_info_list(&mut self, fields: &[String]) {
        let mut out = Vec::new();
        for tok in fields.iter().map(|s| s.trim()) {
            if IMAGE_INFO_FIELD_KEYS.contains(&tok) && !out.iter().any(|x: &String| x == tok) {
                out.push(tok.to_owned());
                if out.len() >= 3 {
                    break;
                }
            }
        }
        self.image_info_fields = if out.is_empty() {
            DEFAULT_IMAGE_INFO_FIELDS.to_owned()
        } else {
            out.join(",")
        };
    }

    /// 解析出要显示的工具栏按钮（按用户排序）；未知 key 忽略、重复去掉。
    /// 空字符串表示用默认顺序（全部按钮）。
    pub fn toolbar_items(&self) -> Vec<String> {
        let raw = if self.shot_toolbar_items.trim().is_empty() {
            TOOLBAR_ITEM_DEFAULT
        } else {
            self.shot_toolbar_items.as_str()
        };
        let mut out = Vec::new();
        for key in raw.split(',').map(str::trim) {
            if TOOLBAR_ITEM_KEYS.contains(&key) && !out.iter().any(|k: &String| k == key) {
                out.push(key.to_string());
            }
        }
        out
    }

    /// 解析工具栏按钮；缺失的默认项补到末尾（保证功能不因旧配置丢失）。
    pub fn toolbar_items_with_defaults(&self) -> Vec<String> {
        let mut out = self.toolbar_items();
        for key in TOOLBAR_ITEM_KEYS {
            if !out.iter().any(|k: &String| k == key) {
                out.push(key.to_string());
            }
        }
        out
    }

    /// 0.2 原习惯的绑定基线：旧配置缺字段时按这份基线补齐，
    /// 再叠加文件里已存在的字段（因此用户改过的键不会被覆盖）。
    pub fn legacy_default() -> Self {
        Config {
            shot_profile: "legacy".to_string(),
            key_shot_pin: "Ctrl+P".to_string(),
            key_shot_scroll: "Ctrl+Shift+S".to_string(),
            key_shot_quick_save: String::new(),
            key_shot_ocr: String::new(),
            key_shot_screen: String::new(),
            shot_bindings_prev: String::new(),
            ..Config::default()
        }
    }

    /// 读取有效配置；读不到或不合法时退回默认值（只读消费者使用，不写盘）。
    pub fn load() -> Self {
        match load_strict() {
            ConfigLoad::Loaded(config) => config,
            _ => Config::default(),
        }
    }

    pub fn save(&self) -> Result<()> {
        paths::ensure_dirs()?;
        save_atomic_block(&paths::config_path(), self)
    }

    /// 把当前配置导出为可读 TOML 文件（供备份或跨设备迁移）。
    pub fn export_to(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).context("创建导出目录失败")?;
        }
        save_atomic_block(path, self)
    }

    /// 从 TOML 文件导入并校验配置，缺失字段按基线补齐。
    pub fn import_from(path: &Path) -> Result<Config> {
        let raw = std::fs::read_to_string(path).context("读取导入文件失败")?;
        from_toml(&raw)
    }

    /// 取值范围与快捷键合法性检查（补丁合并与配置读取共用）。
    pub fn validate(&self) -> Result<()> {
        if self.max_text_kb == 0 || self.max_text_kb > 4096 {
            bail!("max_text_kb 超出范围 1..=4096");
        }
        if self.max_days < 0 || self.max_items > 1_000_000 {
            bail!("max_items / max_days 超出范围");
        }
        if !(1..=100).contains(&self.jpg_quality) {
            bail!("jpg_quality 超出范围 1..=100");
        }
        if !matches!(self.image_format.as_str(), "png" | "jpg" | "jpeg") {
            bail!("image_format 只能是 png 或 jpg");
        }
        if !self.overlay_dim.is_finite() || !(0.0..=0.9).contains(&self.overlay_dim) {
            bail!("overlay_dim 超出范围 0..=0.9");
        }
        if self.image_max_px > 32_768 || self.emoji_max_px > 32_768 {
            bail!("图片尺寸上限过大");
        }
        if !self.panel_font_size.is_finite() || !(8.0..=40.0).contains(&self.panel_font_size) {
            bail!("panel_font_size 超出范围 8..=40");
        }
        if self.panel_w < 0.0
            || self.panel_h < 0.0
            || self.panel_w > 10_000.0
            || self.panel_h > 10_000.0
        {
            bail!("面板尺寸超出范围");
        }
        if !matches!(self.theme.as_str(), "system" | "light" | "dark") {
            bail!("theme 只能是 system / light / dark");
        }
        if !matches!(self.panel_view.as_str(), "list" | "card") {
            bail!("panel_view 只能是 list / card");
        }
        if self.exclude_apps.len() > 2048 {
            bail!("exclude_apps 过长");
        }
        if !matches!(self.shot_profile.as_str(), "legacy" | "quick") {
            bail!("shot_profile 只能是 legacy / quick");
        }
        if self.shot_bindings_prev.len() > 2048 {
            bail!("shot_bindings_prev 过长");
        }
        if self.shot_toolbar_items.len() > 1024 {
            bail!("shot_toolbar_items 过长");
        }
        if !(55..=100).contains(&self.panel_opacity) {
            bail!("panel_opacity 超出范围 55..=100");
        }
        if !(5..=85).contains(&self.panel_bg_image_opacity) {
            bail!("panel_bg_image_opacity 超出范围 5..=85");
        }
        if !self.theme_accent.trim().is_empty() && parse_hex_rgb(&self.theme_accent).is_none() {
            bail!("theme_accent 必须是合法的 #RRGGBB 色值");
        }
        if !self.panel_bg_color.trim().is_empty() && parse_hex_rgb(&self.panel_bg_color).is_none() {
            bail!("panel_bg_color 必须是合法的 #RRGGBB 色值");
        }
        if self.panel_bg_image.len() > 1024 {
            bail!("panel_bg_image 路径过长");
        }
        if self.image_info_fields.len() > 256 {
            bail!("image_info_fields 过长");
        }
        if !matches!(self.language.as_str(), "zh" | "en") {
            bail!("language 只能是 zh 或 en");
        }

        // 三个全局热键：格式合法、至少一个修饰键、规范 (mods, vk) 两两不同。
        let globals = [
            ("hotkey", &self.hotkey),
            ("capture_hotkey", &self.capture_hotkey),
            ("search_hotkey", &self.search_hotkey),
        ];
        let mut parsed_globals: Vec<(&str, (u32, u32))> = Vec::new();
        for (name, spec) in globals {
            let Some((mods, vk)) = crate::hotkey::parse(spec) else {
                bail!("{name} 格式不正确（例：Ctrl+Shift+V）");
            };
            if mods == 0 {
                bail!("{name} 必须带至少一个修饰键");
            }
            let canonical = (mods, vk);
            if parsed_globals.iter().any(|(_, c)| *c == canonical) {
                bail!("{name} 与其他全局热键重复");
            }
            parsed_globals.push((name, canonical));
        }

        // 面板内 5 个与截图内 12 个快捷键：可解析、不接受被静默忽略的 Win 修饰键、同上下文不重复。
        // 截图绑定里空字符串表示「未绑定」（原版没有快速保存/识别/当前屏键），允许为空。
        let validate_ctx = |title: &str,
                            keys: &[(&str, &String)],
                            allow_empty: bool|
         -> Result<()> {
            let mut seen: Vec<(String, Combo)> = Vec::new();
            for (name, spec) in keys {
                if allow_empty && spec.trim().is_empty() {
                    continue;
                }
                let Some(combo) = parse_combo(spec) else {
                    bail!("{title}快捷键 {name} 格式不正确（不接受 Win 修饰键或无法解析的写法）");
                };
                if seen.iter().any(|(_, c)| *c == combo) {
                    bail!("{title}快捷键 {name} 与其他按键重复");
                }
                seen.push((name.to_string(), combo));
            }
            Ok(())
        };
        validate_ctx(
            "面板",
            &[
                ("key_paste", &self.key_paste),
                ("key_copy", &self.key_copy),
                ("key_pin", &self.key_pin),
                ("key_delete", &self.key_delete),
                ("key_close", &self.key_close),
            ],
            false,
        )?;
        validate_ctx(
            "截图",
            &[
                ("key_shot_confirm", &self.key_shot_confirm),
                ("key_shot_copy", &self.key_shot_copy),
                ("key_shot_save", &self.key_shot_save),
                ("key_shot_pin", &self.key_shot_pin),
                ("key_shot_scroll", &self.key_shot_scroll),
                ("key_shot_undo", &self.key_shot_undo),
                ("key_shot_redo", &self.key_shot_redo),
                ("key_shot_back", &self.key_shot_back),
                ("key_shot_close", &self.key_shot_close),
                ("key_shot_quick_save", &self.key_shot_quick_save),
                ("key_shot_ocr", &self.key_shot_ocr),
                ("key_shot_screen", &self.key_shot_screen),
            ],
            true,
        )?;
        // 0.3.0 快捷方案中与截图局部动作同名的按键不得与全局热键重复，
        // 避免切换方案时静默抢占 Ctrl+1 之类的全局键。
        for (name, spec) in [
            ("key_shot_quick_save", &self.key_shot_quick_save),
            ("key_shot_ocr", &self.key_shot_ocr),
            ("key_shot_screen", &self.key_shot_screen),
        ] {
            if spec.trim().is_empty() {
                continue;
            }
            if let Some((mods, vk)) = crate::hotkey::parse(spec) {
                if parsed_globals.iter().any(|(_, c)| *c == (mods, vk)) {
                    bail!("{name} 与全局热键重复，不能静默抢占");
                }
            }
        }
        Ok(())
    }

    /// 截图落盘目录（绝对路径）。
    pub fn save_dir(&self) -> std::path::PathBuf {
        if self.save_dir.trim().is_empty() {
            return paths::pictures_dir();
        }
        std::path::PathBuf::from(self.save_dir.trim())
    }

    /// 收藏夹目录：截图工具栏「★ → 存到收藏夹」的落盘位置。
    /// 没配就用默认截图目录下的 `收藏`，不跟普通截图混。
    pub fn collect_dir(&self) -> std::path::PathBuf {
        if self.collect_dir.trim().is_empty() {
            return paths::pictures_dir().join("收藏");
        }
        std::path::PathBuf::from(self.collect_dir.trim())
    }

    /// 收藏夹目标路径：`收藏_{date}_{time}.png`，重名自动加序号。
    pub fn next_collect_path(&self) -> std::path::PathBuf {
        let dir = self.collect_dir();
        let stamp = crate::timefmt::now()
            .iso_minute()
            .replace([':', '-', ' '], "");
        let mut candidate = dir.join(format!("收藏_{stamp}.png"));
        if candidate.exists() {
            for n in 2..1000 {
                candidate = dir.join(format!("收藏_{stamp} ({n}).png"));
                if !candidate.exists() {
                    break;
                }
            }
        }
        candidate
    }

    /// 按模板生成文件名（不含目录、不含扩展名）。
    ///
    /// 模板支持 `{date}` `{time}` `{w}` `{h}`，留空或全无有效字符时退回默认。
    pub fn file_stem(&self, width: u32, height: u32) -> String {
        let now = crate::timefmt::now();
        let mut stem = self.save_filename.trim().to_owned();
        if stem.is_empty() {
            stem = "clippin_{date}_{time}".to_owned();
        }
        let stem = stem
            .replace("{date}", &now.date())
            .replace("{time}", &now.time())
            .replace("{w}", &width.to_string())
            .replace("{h}", &height.to_string());
        // 文件名里不允许出现的字符，统一替换掉，避免用户写了模板导致存不进去。
        let cleaned: String = stem
            .chars()
            .map(|c| match c {
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
                c => c,
            })
            .collect();
        let trimmed = cleaned.trim().to_owned();
        if trimmed.is_empty() {
            format!("clippin_{}_{}", now.date(), now.time())
        } else {
            trimmed
        }
    }

    /// 截图目标路径：模板 + 目录 + 扩展名；重名自动加 (2)(3)……
    pub fn next_save_path(&self, width: u32, height: u32) -> std::path::PathBuf {
        let dir = self.save_dir();
        let stem = self.file_stem(width, height);
        let ext = self.image_ext();
        let mut candidate = dir.join(format!("{stem}.{ext}"));
        if candidate.exists() {
            for n in 2..1000 {
                candidate = dir.join(format!("{stem} ({n}).{ext}"));
                if !candidate.exists() {
                    break;
                }
            }
        }
        candidate
    }

    /// 截图文件名的扩展名。
    pub fn image_ext(&self) -> &'static str {
        if self.image_format.eq_ignore_ascii_case("jpg")
            || self.image_format.eq_ignore_ascii_case("jpeg")
        {
            "jpg"
        } else {
            "png"
        }
    }

    /// 覆盖层快捷键是否命中。`spec` 解析失败时返回 false（宁可没反应，也不要乱响应）。
    pub fn shot_hit(&self, spec: &str, ctrl: bool, shift: bool, alt: bool, vk: u32) -> bool {
        let Some(c) = parse_combo(spec) else {
            return false;
        };
        c.ctrl == ctrl && c.shift == shift && c.alt == alt && c.vk == vk
    }
}

/// 一个按键组合：修饰键 + Win32 虚拟键码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Combo {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub vk: u32,
}

/// 解析 `Ctrl+Shift+S` 这类写法。大小写、空格都不敏感，修饰键顺序随意。
pub fn parse_combo(spec: &str) -> Option<Combo> {
    let mut combo = Combo {
        ctrl: false,
        shift: false,
        alt: false,
        vk: 0,
    };
    let spec = spec.trim();
    if spec.is_empty() {
        return None;
    }
    let parts: Vec<&str> = spec.split('+').map(|p| p.trim()).collect();
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            return None;
        }
        let low = part.to_ascii_lowercase();
        let is_last = i + 1 == parts.len();
        match low.as_str() {
            "ctrl" | "ctl" | "control" => combo.ctrl = true,
            "shift" => combo.shift = true,
            "alt" => combo.alt = true,
            // 旧的解析会把 Win 静默忽略（Win+S 被当成 S），这里明确拒绝。
            "win" | "meta" | "super" | "cmd" => return None,
            _ if is_last => {
                combo.vk = vk_of(&low)?;
            }
            // 修饰键后面还跟着东西，说明中间蹦出了不认识的词
            _ => return None,
        }
    }
    if combo.vk == 0 {
        None
    } else {
        Some(combo)
    }
}

/// 键名 → 虚拟键码。只收常用键：字母、数字、F1-F12、编辑键、方向键、括号。
fn vk_of(name: &str) -> Option<u32> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_alphabetic() {
            return Some(c.to_ascii_uppercase() as u32);
        }
        if c.is_ascii_digit() {
            return Some(c as u32);
        }
    }
    let vk = match name {
        "enter" | "return" => 0x0D,
        "esc" | "escape" => 0x1B,
        "space" => 0x20,
        "tab" => 0x09,
        "backspace" | "back" => 0x08,
        "delete" | "del" => 0x2E,
        "insert" | "ins" => 0x2D,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "up" => 0x26,
        "down" => 0x28,
        "left" => 0x25,
        "right" => 0x27,
        "[" | "bracketleft" => 0xDB,
        "]" | "bracketright" => 0xDD,
        _ => {
            if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
                if (1..=12).contains(&n) {
                    return Some(0x70 + n - 1);
                }
            }
            return None;
        }
    };
    Some(vk)
}

#[cfg(test)]
mod combo_tests {
    use super::{parse_combo, Combo};

    #[test]
    fn parses_common_specs() {
        assert_eq!(
            parse_combo("Ctrl+Shift+S"),
            Some(Combo {
                ctrl: true,
                shift: true,
                alt: false,
                vk: 0x53
            })
        );
        assert_eq!(
            parse_combo("enter"),
            Some(Combo {
                ctrl: false,
                shift: false,
                alt: false,
                vk: 0x0D
            })
        );
        assert_eq!(parse_combo("Ctrl+F5").map(|c| c.vk), Some(0x74));
        assert_eq!(parse_combo("Backspace").map(|c| c.vk), Some(0x08));
        assert_eq!(parse_combo("Ctrl+Shift"), None);
        assert_eq!(parse_combo("Ctrl+Nope"), None);
        assert_eq!(parse_combo(""), None);
    }

    #[test]
    fn modifier_order_does_not_matter() {
        assert_eq!(parse_combo("Shift+Ctrl+A"), parse_combo("Ctrl+Shift+A"));
    }
}

// ---------------------------------------------------------------- 读写与补丁

pub fn load_strict() -> ConfigLoad {
    load_strict_at(&paths::config_path())
}

/// 区分「文件不存在 / 合法 / 不可读或解析失败 / 取值非法」，失败时绝不改写原文件。
pub fn load_strict_at(path: &Path) -> ConfigLoad {
    match std::fs::read(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => ConfigLoad::FirstRun,
        Err(err) => ConfigLoad::Invalid(format!("读取配置失败: {err}")),
        Ok(bytes) => {
            let text = match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(_) => return ConfigLoad::Invalid("配置文件不是有效的 UTF-8".to_owned()),
            };
            match from_toml(&text) {
                Ok(config) => ConfigLoad::Loaded(config),
                Err(err) => ConfigLoad::Invalid(format!("{err:#}")),
            }
        }
    }
}

/// 解析并校验一段 TOML 配置。
///
/// 旧版配置文件没有 `shot_profile` 字段：先以 `Config::legacy_default()` 为基线，
/// 再叠加文件里已有的字段，因此原习惯绑定与用户自定义键都能保留；
/// 全新安装（`Config::default()`）则使用快捷截图方案。
pub fn from_toml(text: &str) -> Result<Config> {
    let parsed: toml::Value = toml::from_str(text).context("解析配置文件失败")?;
    let parsed_table = parsed.as_table().cloned().unwrap_or_default();
    let legacy = !parsed_table.contains_key("shot_profile");
    let base = if legacy {
        Config::legacy_default()
    } else {
        Config::default()
    };
    let base_text = config_to_toml(&base)?;
    let mut merged: toml::Table = toml::from_str(&base_text).context("生成配置基线失败")?;
    for (key, value) in parsed_table {
        merged.insert(key, value);
    }
    let config: Config = toml::Value::Table(merged)
        .try_into()
        .context("解析配置文件失败")?;
    config.validate().context("配置值不合法")?;
    Ok(config)
}

pub fn config_to_toml(config: &Config) -> Result<String> {
    toml::to_string_pretty(config).context("序列化配置失败")
}

fn config_table(config: &Config) -> Result<toml::Table> {
    let text = config_to_toml(config)?;
    let value: toml::Value = toml::from_str(&text).context("配置转表失败")?;
    match value {
        toml::Value::Table(table) => Ok(table),
        _ => bail!("配置不是键值表"),
    }
}

/// 只把 old → new 之间有变化的字段序列化成 TOML 补丁，供字段级提交。
pub fn diff_patch(old: &Config, new: &Config) -> Result<String> {
    let old_table = config_table(old)?;
    let new_table = config_table(new)?;
    let mut out = String::new();
    for (key, value) in &new_table {
        if old_table.get(key) != Some(value) {
            let mut one = toml::map::Map::new();
            one.insert(key.clone(), value.clone());
            let text = toml::to_string(&toml::Value::Table(one)).context("生成配置补丁失败")?;
            out.push_str(&text);
        }
    }
    Ok(out)
}

/// 把补丁合并进当前配置并做完整校验；未知字段、类型错误、非法取值都拒绝。
pub fn merge_patch(current: &Config, patch: &str) -> Result<Config> {
    if patch.trim().is_empty() {
        return Ok(current.clone());
    }
    let mut table = config_table(current)?;
    let patch_val: toml::Value = toml::from_str(patch).context("解析配置补丁失败")?;
    let Some(patch_table) = patch_val.as_table() else {
        bail!("配置补丁必须是键值表");
    };
    for (key, value) in patch_table {
        if !table.contains_key(key) {
            bail!("未知配置项: {key}");
        }
        table.insert(key.clone(), value.clone());
    }
    let text = toml::to_string(&toml::Value::Table(table)).context("合并配置失败")?;
    from_toml(&text)
}

fn save_atomic_block(path: &Path, config: &Config) -> Result<()> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.toml");
    let temp = path.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
    save_atomic_with_temp(path, &temp, config)
}

/// 同目录临时文件写入 + flush + sync，再原子 rename 替换；任何失败都不动原件。
pub fn save_atomic_with_temp(path: &Path, temp: &Path, config: &Config) -> Result<()> {
    use std::io::Write;

    let text = config_to_toml(config)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let write_result = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(temp)
            .context("创建配置临时文件失败")?;
        file.write_all(text.as_bytes())
            .context("写配置临时文件失败")?;
        file.flush().context("刷新配置临时文件失败")?;
        file.sync_all().context("同步配置临时文件失败")?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = std::fs::remove_file(temp);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(temp, path) {
        let _ = std::fs::remove_file(temp);
        return Err(err).context("替换配置文件失败");
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod config_io_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "clippin-cfg-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn config_io_missing_file_is_first_run_then_roundtrips() {
        let dir = temp_dir("first-run");
        let path = dir.join("config.toml");
        assert!(matches!(load_strict_at(&path), ConfigLoad::FirstRun));
        let mut cfg = Config::default();
        cfg.panel_font_size = 15.0;
        cfg.save_dir = "D:/captures".to_owned();
        let tmp = dir.join(".config.toml.tmp");
        save_atomic_with_temp(&path, &tmp, &cfg).unwrap();
        assert!(!tmp.exists(), "临时文件必须已 rename 成正式文件");
        match load_strict_at(&path) {
            ConfigLoad::Loaded(loaded) => {
                assert_eq!(loaded.panel_font_size, 15.0);
                assert_eq!(loaded.save_dir, "D:/captures");
                assert_eq!(loaded, cfg);
            }
            other => panic!("expected Loaded, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_io_bad_toml_preserves_original_bytes() {
        let dir = temp_dir("bad-toml");
        let path = dir.join("config.toml");
        let raw = b"hotkey = \"Ctrl+Alt+V\"\nmax_items = [unterminated\n";
        std::fs::write(&path, raw).unwrap();
        match load_strict_at(&path) {
            ConfigLoad::Invalid(reason) => assert!(!reason.is_empty()),
            other => panic!("坏 TOML 必须判为 Invalid: {other:?}"),
        }
        assert_eq!(std::fs::read(&path).unwrap(), raw, "坏文件必须原字节保留");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_io_non_utf8_and_illegal_values_are_invalid_and_untouched() {
        let dir = temp_dir("non-utf8");
        let path = dir.join("config.toml");
        let raw = [0xffu8, 0xfe, 0x00, 0x01, 0x80];
        std::fs::write(&path, raw).unwrap();
        assert!(matches!(load_strict_at(&path), ConfigLoad::Invalid(_)));
        assert_eq!(std::fs::read(&path).unwrap(), raw);

        let illegal = b"jpg_quality = 200\n";
        std::fs::write(&path, illegal).unwrap();
        assert!(matches!(load_strict_at(&path), ConfigLoad::Invalid(_)));
        assert_eq!(std::fs::read(&path).unwrap(), illegal);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_io_old_fields_are_filled_from_defaults() {
        let dir = temp_dir("old-fields");
        let path = dir.join("config.toml");
        std::fs::write(&path, "hotkey = \"Ctrl+Alt+V\"\n").unwrap();
        match load_strict_at(&path) {
            ConfigLoad::Loaded(cfg) => {
                assert_eq!(cfg.hotkey, "Ctrl+Alt+V", "已有字段保持");
                assert_eq!(
                    cfg.max_items,
                    Config::default().max_items,
                    "旧文件缺的字段补默认"
                );
                assert_eq!(cfg.search_hotkey, "Ctrl+Shift+F");
                cfg.validate().unwrap();
            }
            other => panic!("旧字段文件应加载成功: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_toolbar_items_parse_order_filter_and_defaults() {
        let mut c = Config::default();
        // 顺序保留、未知 key 忽略、重复去掉
        c.shot_toolbar_items = "copy, bogus, pen, copy, undo".to_owned();
        assert_eq!(c.toolbar_items(), vec!["copy", "pen", "undo"]);
        // 缺失的默认项补到末尾，保证功能不丢
        let full = c.toolbar_items_with_defaults();
        assert_eq!(full.len(), TOOLBAR_ITEM_KEYS.len());
        assert_eq!(&full[..3], &["copy", "pen", "undo"]);
        // 空串 = 默认全量
        c.shot_toolbar_items.clear();
        assert_eq!(c.toolbar_items().len(), TOOLBAR_ITEM_KEYS.len());
        // 表情贴纸是默认按钮之一
        assert!(c.toolbar_items().iter().any(|k| k == "sticker"));
    }

    #[test]
    fn config_io_write_failure_keeps_original_and_cleans_temp() {
        let dir = temp_dir("write-fail");
        let path = dir.join("config.toml");
        let good = Config::default();
        save_atomic_with_temp(&path, &dir.join("ok.tmp"), &good).unwrap();
        let original = std::fs::read(&path).unwrap();

        // 用一个同名目录占住临时文件路径，模拟写临时文件失败
        let blocked_tmp = dir.join("blocked.tmp");
        std::fs::create_dir_all(&blocked_tmp).unwrap();
        let mut changed = good.clone();
        changed.panel_font_size = 18.0;
        assert!(save_atomic_with_temp(&path, &blocked_tmp, &changed).is_err());
        assert_eq!(
            std::fs::read(&path).unwrap(),
            original,
            "写失败时原件必须不变"
        );
        assert!(matches!(load_strict_at(&path), ConfigLoad::Loaded(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_v05_defaults_and_theme_validation() {
        let mut c = Config::default();
        assert!(!c.save_dir.trim().is_empty(), "默认保存目录不可留空");
        assert!(!c.collect_dir.trim().is_empty(), "默认收藏夹目录不可留空");
        assert_eq!(c.image_info_list(), vec!["daily_seq", "time", "dims"]);
        assert!(c.panel_animations);
        assert_eq!(c.panel_opacity, 96);

        c.theme_accent = "#10B981".to_owned();
        c.panel_bg_color = "#141C2B".to_owned();
        c.panel_opacity = 80;
        c.panel_bg_image_opacity = 35;
        assert!(c.validate().is_ok());

        c.panel_opacity = 20;
        assert!(c.validate().is_err());
        c.panel_opacity = 90;
        c.theme_accent = "not-a-color".to_owned();
        assert!(c.validate().is_err());
    }
}
