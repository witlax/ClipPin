//! Canonical action labels shared by toolbars, shortcuts, menus and hints.
//!
//! Same action => same Chinese name, same [`IconId`] and same tooltip text in
//! every surface. The table is data only; keyboard/mouse resolution lives in
//! `clippin_core::shot_actions` (core cannot depend on this crate because the
//! daemon must stay free of UI crates).

use crate::icons::IconId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum ActionId {
    Copy = 0,
    SaveAs,
    QuickSave,
    Pin,
    Ocr,
    ScrollCapture,
    Undo,
    Redo,
    Close,
    Paste,
    Delete,
    PinHistory,
    Collect,
    Emoji,
    Move,
    Shapes,
    Pen,
    Highlight,
    Mosaic,
    Picker,
    TextAnnotate,
    NumberAnnotate,
    Search,
    Layout,
    More,
    Settings,
    Fullscreen,
    VirtualDesktop,
    FilterAll,
    FilterText,
    FilterImage,
    FilterFiles,
    FilterPinned,
    Gallery,
}

/// One row of the shared action table.
#[derive(Debug, Clone, Copy)]
pub struct ActionLabel {
    pub id: ActionId,
    /// Canonical Chinese name (menu, tooltip title, settings row).
    pub zh: &'static str,
    /// Canonical English name.
    pub en: &'static str,
    /// Single glyph used everywhere this action appears.
    pub icon: IconId,
    /// Tooltip body in Chinese.
    pub tip: &'static str,
    /// Tooltip body in English.
    pub tip_en: &'static str,
}

impl ActionLabel {
    #[inline]
    pub fn label(self, english: bool) -> &'static str {
        if english {
            self.en
        } else {
            self.zh
        }
    }

    #[inline]
    pub fn tooltip(self, english: bool) -> &'static str {
        if english {
            self.tip_en
        } else {
            self.tip
        }
    }
}

pub const ACTIONS: &[ActionLabel] = &[
    ActionLabel {
        id: ActionId::Copy,
        zh: "复制",
        en: "Copy",
        icon: IconId::Copy,
        tip: "把选区图片复制到剪贴板",
        tip_en: "Copy selection image to clipboard",
    },
    ActionLabel {
        id: ActionId::SaveAs,
        zh: "另存为",
        en: "Save As",
        icon: IconId::Save,
        tip: "选择位置和格式保存；取消后回到编辑",
        tip_en: "Choose location and format to save",
    },
    ActionLabel {
        id: ActionId::QuickSave,
        zh: "快速保存",
        en: "Quick Save",
        icon: IconId::Download,
        tip: "使用已验证目录直接保存",
        tip_en: "Save directly to default folder",
    },
    ActionLabel {
        id: ActionId::Pin,
        zh: "贴图",
        en: "Pin",
        icon: IconId::PinWindow,
        tip: "把截图贴到屏幕上（不等同于历史置顶）",
        tip_en: "Pin screenshot floating on screen",
    },
    ActionLabel {
        id: ActionId::Ocr,
        zh: "识别文字",
        en: "OCR",
        icon: IconId::Ocr,
        tip: "对选区做文字识别",
        tip_en: "Recognize text in selection",
    },
    ActionLabel {
        id: ActionId::ScrollCapture,
        zh: "长截图",
        en: "Scroll",
        icon: IconId::Scroll,
        tip: "滚动拼接长截图",
        tip_en: "Capture scrolling long screenshot",
    },
    ActionLabel {
        id: ActionId::Undo,
        zh: "撤销",
        en: "Undo",
        icon: IconId::Undo,
        tip: "撤销上一步标注",
        tip_en: "Undo last annotation",
    },
    ActionLabel {
        id: ActionId::Redo,
        zh: "重做",
        en: "Redo",
        icon: IconId::Redo,
        tip: "恢复刚撤销的标注",
        tip_en: "Redo undone annotation",
    },
    ActionLabel {
        id: ActionId::Close,
        zh: "关闭",
        en: "Close",
        icon: IconId::Close,
        tip: "退出截图",
        tip_en: "Exit capture",
    },
    ActionLabel {
        id: ActionId::Paste,
        zh: "粘贴",
        en: "Paste",
        icon: IconId::Paste,
        tip: "把这条内容粘贴到原窗口",
        tip_en: "Paste item into previous window",
    },
    ActionLabel {
        id: ActionId::Delete,
        zh: "删除",
        en: "Delete",
        icon: IconId::Delete,
        tip: "删除选中的标注或历史条目",
        tip_en: "Delete selected annotation or history item",
    },
    ActionLabel {
        id: ActionId::PinHistory,
        zh: "置顶",
        en: "Pin",
        icon: IconId::PinFilled,
        tip: "把历史条目固定在列表顶部",
        tip_en: "Pin item to top of clipboard history",
    },
    ActionLabel {
        id: ActionId::Collect,
        zh: "收藏到图库",
        en: "Collect",
        icon: IconId::Star,
        tip: "收藏当前截图或表情",
        tip_en: "Save screenshot to emoji gallery",
    },
    ActionLabel {
        id: ActionId::Emoji,
        zh: "表情",
        en: "Emoji",
        icon: IconId::Smile,
        tip: "打开表情库",
        tip_en: "Open emoji library",
    },
    ActionLabel {
        id: ActionId::Move,
        zh: "移动选区",
        en: "Move",
        icon: IconId::Move,
        tip: "拖动选区或在选区内移动标注",
        tip_en: "Move selection or annotations",
    },
    ActionLabel {
        id: ActionId::Shapes,
        zh: "形状",
        en: "Shapes",
        icon: IconId::Shapes,
        tip: "矩形、椭圆、箭头",
        tip_en: "Rectangle, ellipse, spotlight",
    },
    ActionLabel {
        id: ActionId::Pen,
        zh: "画笔",
        en: "Pen",
        icon: IconId::Pen,
        tip: "自由画笔",
        tip_en: "Freehand pen",
    },
    ActionLabel {
        id: ActionId::Highlight,
        zh: "高亮",
        en: "Highlight",
        icon: IconId::Highlight,
        tip: "半透明高亮笔",
        tip_en: "Translucent highlighter",
    },
    ActionLabel {
        id: ActionId::Mosaic,
        zh: "马赛克",
        en: "Mosaic",
        icon: IconId::Mosaic,
        tip: "对选区内容打码",
        tip_en: "Pixelate or blur area",
    },
    ActionLabel {
        id: ActionId::Picker,
        zh: "取色",
        en: "Color Picker",
        icon: IconId::Picker,
        tip: "拾取屏幕颜色并复制色值",
        tip_en: "Pick screen color and copy code",
    },
    ActionLabel {
        id: ActionId::TextAnnotate,
        zh: "文字标注",
        en: "Text",
        icon: IconId::Text,
        tip: "在选区里输入文字",
        tip_en: "Add text annotation",
    },
    ActionLabel {
        id: ActionId::NumberAnnotate,
        zh: "序号",
        en: "Number",
        icon: IconId::Number,
        tip: "按顺序放置序号标记",
        tip_en: "Place sequential step markers",
    },
    ActionLabel {
        id: ActionId::Search,
        zh: "搜索",
        en: "Search",
        icon: IconId::Search,
        tip: "搜索历史内容",
        tip_en: "Search clipboard history",
    },
    ActionLabel {
        id: ActionId::Layout,
        zh: "切换布局",
        en: "Layout",
        icon: IconId::Layout,
        tip: "在列表与卡片视图间切换",
        tip_en: "Switch view layout",
    },
    ActionLabel {
        id: ActionId::More,
        zh: "更多",
        en: "More",
        icon: IconId::More,
        tip: "更多操作",
        tip_en: "More actions",
    },
    ActionLabel {
        id: ActionId::Settings,
        zh: "设置",
        en: "Settings",
        icon: IconId::Settings,
        tip: "打开设置",
        tip_en: "Open settings",
    },
    ActionLabel {
        id: ActionId::Fullscreen,
        zh: "当前屏截图",
        en: "Current Screen",
        icon: IconId::Fullscreen,
        tip: "选中当前显示器整屏",
        tip_en: "Select full current monitor",
    },
    ActionLabel {
        id: ActionId::VirtualDesktop,
        zh: "虚拟桌面",
        en: "All Displays",
        icon: IconId::Display,
        tip: "选中所有显示器",
        tip_en: "Select entire virtual desktop",
    },
    ActionLabel {
        id: ActionId::FilterAll,
        zh: "全部",
        en: "All",
        icon: IconId::Database,
        tip: "显示全部历史",
        tip_en: "Show all history",
    },
    ActionLabel {
        id: ActionId::FilterText,
        zh: "文本",
        en: "Text",
        icon: IconId::Text,
        tip: "只显示文本",
        tip_en: "Text items only",
    },
    ActionLabel {
        id: ActionId::FilterImage,
        zh: "图片",
        en: "Image",
        icon: IconId::Image,
        tip: "只显示图片",
        tip_en: "Image items only",
    },
    ActionLabel {
        id: ActionId::FilterFiles,
        zh: "文件",
        en: "Files",
        icon: IconId::Files,
        tip: "只显示文件路径",
        tip_en: "File items only",
    },
    ActionLabel {
        id: ActionId::FilterPinned,
        zh: "置顶",
        en: "Pinned",
        icon: IconId::Pin,
        tip: "只显示置顶条目",
        tip_en: "Pinned items only",
    },
    ActionLabel {
        id: ActionId::Gallery,
        zh: "图库",
        en: "Gallery",
        icon: IconId::StarOutline,
        tip: "收藏图库与表情入口",
        tip_en: "Emoji and saved gallery",
    },
];

/// Look up the single canonical entry for an action.
pub fn action(id: ActionId) -> &'static ActionLabel {
    ACTIONS
        .iter()
        .find(|entry| entry.id == id)
        .expect("every ActionId has a row in ACTIONS")
}

#[cfg(test)]
mod actions_tests {
    use super::*;

    #[test]
    fn actions_cover_every_id_once() {
        for id in [
            ActionId::Copy,
            ActionId::SaveAs,
            ActionId::QuickSave,
            ActionId::Pin,
            ActionId::Ocr,
            ActionId::ScrollCapture,
            ActionId::FilterImage,
            ActionId::Gallery,
        ] {
            assert_eq!(action(id).id, id);
        }
        assert_eq!(ACTIONS.len(), ActionId::Gallery as usize + 1);
    }

    #[test]
    fn actions_confusable_pairs_use_different_icons() {
        assert_ne!(
            action(ActionId::Pin).icon,
            action(ActionId::PinHistory).icon
        );
        assert_ne!(
            action(ActionId::TextAnnotate).icon,
            action(ActionId::Ocr).icon
        );
        assert_ne!(
            action(ActionId::ScrollCapture).icon,
            action(ActionId::SaveAs).icon
        );
        assert_ne!(action(ActionId::Copy).icon, action(ActionId::SaveAs).icon);
        assert_ne!(
            action(ActionId::FilterImage).icon,
            action(ActionId::FilterFiles).icon
        );
        assert_ne!(
            action(ActionId::Collect).icon,
            action(ActionId::SaveAs).icon
        );
    }
}
