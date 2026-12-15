//! 剪贴板采集前的统一隐私判定（CB-08 扩展）。
//!
//! 在读取正文和图片字节之前先做判定：暂停、系统历史排除标记、类型开关、
//! 来源应用排除、严格来源要求。任一明确排除都直接跳过——不解码、不落盘、不生成缩略图。
//! 判定结果只包含类别与原因，不记录任何剪贴板正文。

use crate::config::Config;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipKind {
    Text,
    Files,
    Image,
}

impl ClipKind {
    pub fn label(self) -> &'static str {
        match self {
            ClipKind::Text => "文本",
            ClipKind::Files => "文件",
            ClipKind::Image => "图片",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Collect,
    Skip(&'static str),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrivacyRules {
    pub paused: bool,
    pub store_images: bool,
    /// 来源不确定时是否仍然拒绝记录（严格排除）。
    pub strict_source: bool,
    /// 排除的来源应用（小写、已 trim、去空项）。
    pub exclude_apps: Vec<String>,
}

impl PrivacyRules {
    pub fn from_config(config: &Config) -> Self {
        let exclude_apps = parse_app_list(&config.exclude_apps);
        Self {
            paused: false,
            store_images: config.store_images,
            strict_source: config.privacy_strict,
            exclude_apps,
        }
    }

    /// 读取剪贴板内容之前调用。`source_app` 为来源进程名（可能未知）。
    pub fn evaluate(
        &self,
        kind: ClipKind,
        source_app: Option<&str>,
        system_excluded: bool,
    ) -> Decision {
        if self.paused {
            return Decision::Skip("已暂停记录");
        }
        if system_excluded {
            return Decision::Skip("系统标记为不进入剪贴板历史");
        }
        if kind == ClipKind::Image && !self.store_images {
            return Decision::Skip("图片记录已关闭");
        }
        let source = source_app.map(str::trim).filter(|s| !s.is_empty());
        if let Some(source) = source {
            let lower = source.to_ascii_lowercase();
            let with_exe = format!("{lower}.exe");
            if self
                .exclude_apps
                .iter()
                .any(|app| app == &lower || app == &with_exe || format!("{app}.exe") == lower)
            {
                return Decision::Skip("来源应用已排除");
            }
            return Decision::Collect;
        }
        if self.strict_source {
            return Decision::Skip("来源未知且启用了严格排除");
        }
        Decision::Collect
    }
}

/// 解析逗号/分号分隔的应用名列表：去空、trim、转小写、去重。
pub fn parse_app_list(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in raw.split([',', ';', '\n']) {
        let name = part.trim().to_ascii_lowercase();
        if name.is_empty() || out.contains(&name) {
            continue;
        }
        out.push(name);
    }
    out
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use super::*;

    fn rules() -> PrivacyRules {
        PrivacyRules {
            paused: false,
            store_images: true,
            strict_source: false,
            exclude_apps: Vec::new(),
        }
    }

    #[test]
    fn privacy_paused_skips_all_kinds() {
        let mut r = rules();
        r.paused = true;
        for kind in [ClipKind::Text, ClipKind::Files, ClipKind::Image] {
            assert!(matches!(
                r.evaluate(kind, Some("notepad.exe"), false),
                Decision::Skip(_)
            ));
        }
    }

    #[test]
    fn privacy_system_history_exclusion_short_circuits() {
        let r = rules();
        for kind in [ClipKind::Text, ClipKind::Files, ClipKind::Image] {
            assert_eq!(
                r.evaluate(kind, Some("notepad.exe"), true),
                Decision::Skip("系统标记为不进入剪贴板历史")
            );
        }
        // 即使来源在排除名单/暂停，也不会读取内容后再判断
        let mut paused = rules();
        paused.paused = true;
        assert_eq!(
            paused.evaluate(ClipKind::Text, None, true),
            Decision::Skip("已暂停记录")
        );
    }

    #[test]
    fn privacy_type_switch_blocks_only_images() {
        let mut r = rules();
        r.store_images = false;
        assert_eq!(
            r.evaluate(ClipKind::Image, Some("snipaste.exe"), false),
            Decision::Skip("图片记录已关闭")
        );
        assert_eq!(
            r.evaluate(ClipKind::Text, Some("notepad.exe"), false),
            Decision::Collect
        );
        assert_eq!(
            r.evaluate(ClipKind::Files, Some("explorer.exe"), false),
            Decision::Collect
        );
    }

    #[test]
    fn privacy_excluded_source_app_is_case_insensitive_and_accepts_exe_suffix() {
        let mut r = rules();
        r.exclude_apps = parse_app_list(" KeePass.exe, 1Password ; keepass.exe,, ");
        assert_eq!(
            r.exclude_apps,
            vec!["keepass.exe".to_owned(), "1password".to_owned()]
        );
        assert_eq!(
            r.evaluate(ClipKind::Text, Some("KEEpass.exe"), false),
            Decision::Skip("来源应用已排除")
        );
        assert_eq!(
            r.evaluate(ClipKind::Text, Some("1password"), false),
            Decision::Skip("来源应用已排除")
        );
        assert_eq!(
            r.evaluate(ClipKind::Text, Some("notepad.exe"), false),
            Decision::Collect
        );
    }

    #[test]
    fn privacy_strict_mode_skips_unknown_source() {
        let mut r = rules();
        r.strict_source = true;
        assert_eq!(
            r.evaluate(ClipKind::Text, None, false),
            Decision::Skip("来源未知且启用了严格排除")
        );
        assert_eq!(
            r.evaluate(ClipKind::Text, Some("   "), false),
            Decision::Skip("来源未知且启用了严格排除")
        );
        assert_eq!(
            r.evaluate(ClipKind::Text, Some("Code.exe"), false),
            Decision::Collect
        );
    }

    #[test]
    fn privacy_non_strict_allows_unknown_source() {
        let r = rules();
        for kind in [ClipKind::Text, ClipKind::Files, ClipKind::Image] {
            assert_eq!(r.evaluate(kind, None, false), Decision::Collect);
        }
    }

    #[test]
    fn privacy_rules_from_config_parse_exclusions() {
        let mut cfg = Config::default();
        cfg.skip_sensitive = true;
        cfg.store_images = false;
        cfg.privacy_strict = true;
        cfg.exclude_apps = "KeePass.exe; Bitwarden".to_owned();
        let r = PrivacyRules::from_config(&cfg);
        assert!(!r.store_images);
        assert!(r.strict_source);
        assert_eq!(
            r.exclude_apps,
            vec!["keepass.exe".to_owned(), "bitwarden".to_owned()]
        );
        assert_eq!(
            r.evaluate(ClipKind::Image, Some("Bitwarden.exe"), false),
            Decision::Skip("图片记录已关闭")
        );
    }
}
