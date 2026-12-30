use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemKind {
    Text,
    Html,
    Rtf,
    Image,
    Files,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemKind::Text => "text",
            ItemKind::Html => "html",
            ItemKind::Rtf => "rtf",
            ItemKind::Image => "image",
            ItemKind::Files => "files",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        match s {
            "html" => ItemKind::Html,
            "rtf" => ItemKind::Rtf,
            "image" => ItemKind::Image,
            "files" => ItemKind::Files,
            _ => ItemKind::Text,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ItemKind::Text => crate::i18n::tr("文本", "Text"),
            ItemKind::Html => "HTML",
            ItemKind::Rtf => "RTF",
            ItemKind::Image => crate::i18n::tr("图片", "Image"),
            ItemKind::Files => crate::i18n::tr("文件", "Files"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ClipItem {
    pub id: i64,
    pub kind: ItemKind,
    /// 列表里显示的一行摘要。
    pub preview: String,
    /// 完整文本（图片/文件类为 None）。
    pub text: Option<String>,
    pub source_app: Option<String>,
    pub size: i64,
    pub pinned: bool,
    pub created_at: i64,
    /// 图片类条目在磁盘上的 PNG 路径。
    pub blob_path: Option<String>,
}

impl ClipItem {
    pub fn is_text(&self) -> bool {
        matches!(self.kind, ItemKind::Text | ItemKind::Html | ItemKind::Rtf)
    }
}
