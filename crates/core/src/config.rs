use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::paths;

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
    /// 是否把图片也存进历史（关掉只留文字/文件，省磁盘）。
    pub store_images: bool,
    /// 截图完成后自动复制到剪贴板。
    pub capture_to_clipboard: bool,
    /// 截图完成后自动保存到 `save_dir`；false 则只在覆盖层里手动 Ctrl+S。
    pub capture_auto_save: bool,
    /// 截图保存目录，空 = `%USERPROFILE%\Pictures\PickBoard`。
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
    /// 覆盖层未选中区域的遮罩浓度（0-0.9）。
    pub overlay_dim: f32,
    /// 历史库图片的最长边上限（像素），超了降到该值再入库；0 = 不限制。
    pub image_max_px: u32,
    /// 表情包导入时的最长边（px），超过就等比缩小。
    pub emoji_max_px: u32,
    /// 导入表情包时是否自动压缩（关掉就原样存）。
    pub emoji_auto_compress: bool,
    /// 截图工具栏「★ → 存到收藏夹」的落盘目录；空 = 图片目录下的 PickBoard\收藏。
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
            store_images: true,
            capture_to_clipboard: true,
            capture_auto_save: false,
            save_dir: String::new(),
            save_filename: "pickboard_{date}_{time}".to_string(),
            notify_after_capture: true,
            copy_path_after_save: false,
            image_format: "png".to_string(),
            jpg_quality: 92,
            overlay_dim: 0.45,
            image_max_px: 4096,
            emoji_max_px: 256,
            emoji_auto_compress: true,
            collect_dir: String::new(),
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
            key_shot_pin: "Ctrl+P".to_string(),
            key_shot_scroll: "Ctrl+Shift+S".to_string(),
            key_shot_undo: "Ctrl+Z".to_string(),
            key_shot_redo: "Ctrl+Y".to_string(),
            key_shot_back: "Backspace".to_string(),
            key_shot_close: "Esc".to_string(),
        }
    }
}

impl Config {
    pub fn load() -> Self {
        std::fs::read_to_string(paths::config_path())
            .ok()
            .and_then(|s| toml::from_str::<Config>(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        paths::ensure_dirs()?;
        let text = toml::to_string_pretty(self)?;
        std::fs::write(paths::config_path(), text)?;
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
    /// 没配就用图片目录下的 `PickBoard\收藏`，不跟截图默认目录混。
    pub fn collect_dir(&self) -> std::path::PathBuf {
        if self.collect_dir.trim().is_empty() {
            return paths::pictures_dir().join("PickBoard").join("收藏");
        }
        std::path::PathBuf::from(self.collect_dir.trim())
    }

    /// 收藏夹目标路径：`收藏_{date}_{time}.png`，重名自动加序号。
    pub fn next_collect_path(&self) -> std::path::PathBuf {
        let dir = self.collect_dir();
        let stamp = crate::timefmt::now().iso_minute().replace([':', '-', ' '], "");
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
            stem = "pickboard_{date}_{time}".to_owned();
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
            format!("pickboard_{}_{}", now.date(), now.time())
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
            "win" | "meta" | "super" | "cmd" => {}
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