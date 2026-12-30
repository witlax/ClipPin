//! 轻量级零依赖多语言支持（简体中文 / English）。
//!
//! 每个进程启动时调用 `set_lang_str(&config.language)` 初始化，
//! 设置页切换语言时实时调用 `set_lang_str` 即可无重启即时刷新整套界面。

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum Lang {
    #[default]
    Zh = 0,
    En = 1,
}

impl Lang {
    pub fn parse(code: &str) -> Self {
        let lower = code.trim().to_ascii_lowercase();
        if lower == "en" || lower.starts_with("en-") || lower.starts_with("en_") || lower == "english" {
            Lang::En
        } else {
            Lang::Zh
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(Lang::Zh as u8);

/// 设置当前进程的界面语言。
pub fn set_lang(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

/// 按配置字符串（`"zh"` / `"en"`）设置当前进程界面语言。
pub fn set_lang_str(code: &str) {
    set_lang(Lang::parse(code));
}

/// 获取当前进程界面语言。
pub fn lang() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == Lang::En as u8 {
        Lang::En
    } else {
        Lang::Zh
    }
}

/// 当前是否为英文界面。
#[inline]
pub fn is_en() -> bool {
    CURRENT.load(Ordering::Relaxed) == Lang::En as u8
}

/// 按指定语言返回对应双语文案（便于无全局副作用的测试与格式化）。
#[inline]
pub fn tr_for(lang: Lang, zh: &'static str, en: &'static str) -> &'static str {
    match lang {
        Lang::En => en,
        Lang::Zh => zh,
    }
}

/// 静态双语文案零开销查询。
#[inline]
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    tr_for(lang(), zh, en)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i18n_parses_and_translates_languages() {
        assert_eq!(Lang::parse("zh"), Lang::Zh);
        assert_eq!(Lang::parse(""), Lang::Zh);
        assert_eq!(Lang::parse("en"), Lang::En);
        assert_eq!(Lang::parse("en-US"), Lang::En);
        assert_eq!(Lang::parse("English"), Lang::En);
        assert_eq!(Lang::Zh.code(), "zh");
        assert_eq!(Lang::En.code(), "en");

        assert_eq!(tr_for(Lang::Zh, "设置", "Settings"), "设置");
        assert_eq!(tr_for(Lang::En, "设置", "Settings"), "Settings");
    }
}
