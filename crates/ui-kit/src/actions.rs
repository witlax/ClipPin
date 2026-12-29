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
    /// Single glyph used everywhere this action appears.
    pub icon: IconId,
    /// Tooltip body: what it does, including the canonical shortcut when the
    /// caller has no user-specific binding (callers append the live binding).
    pub tip: &'static str,
}

pub const ACTIONS: &[ActionLabel] = &[
    ActionLabel {
        id: ActionId::Copy,
        zh: "复制",
        icon: IconId::Copy,
        tip: "把选区图片复制到剪贴板",
    },
    ActionLabel {
        id: ActionId::SaveAs,
        zh: "另存为",
        icon: IconId::Save,
        tip: "选择位置和格式保存；取消后回到编辑",
    },
    ActionLabel {
        id: ActionId::QuickSave,
        zh: "快速保存",
        icon: IconId::Download,
        tip: "使用已验证目录直接保存",
    },
    ActionLabel {
        id: ActionId::Pin,
        zh: "贴图",
        icon: IconId::PinWindow,
        tip: "把截图贴到屏幕上（不等同于历史置顶）",
    },
    ActionLabel {
        id: ActionId::Ocr,
        zh: "识别文字",
        icon: IconId::Ocr,
        tip: "对选区做文字识别",
    },
    ActionLabel {
        id: ActionId::ScrollCapture,
        zh: "长截图",
        icon: IconId::Scroll,
        tip: "滚动拼接长截图",
    },
    ActionLabel {
        id: ActionId::Undo,
        zh: "撤销",
        icon: IconId::Undo,
        tip: "撤销上一步标注",
    },
    ActionLabel {
        id: ActionId::Redo,
        zh: "重做",
        icon: IconId::Redo,
        tip: "恢复刚撤销的标注",
    },
    ActionLabel {
        id: ActionId::Close,
        zh: "关闭",
        icon: IconId::Close,
        tip: "退出截图",
    },
    ActionLabel {
        id: ActionId::Paste,
        zh: "粘贴",
        icon: IconId::Paste,
        tip: "把这条内容粘贴到原窗口",
    },
    ActionLabel {
        id: ActionId::Delete,
        zh: "删除",
        icon: IconId::Delete,
        tip: "删除选中的标注或历史条目",
    },
    ActionLabel {
        id: ActionId::PinHistory,
        zh: "置顶",
        icon: IconId::PinFilled,
        tip: "把历史条目固定在列表顶部",
    },
    ActionLabel {
        id: ActionId::Collect,
        zh: "收藏到图库",
        icon: IconId::Star,
        tip: "收藏当前截图或表情",
    },
    ActionLabel {
        id: ActionId::Emoji,
        zh: "表情",
        icon: IconId::Smile,
        tip: "打开表情库",
    },
    ActionLabel {
        id: ActionId::Move,
        zh: "移动选区",
        icon: IconId::Move,
        tip: "拖动选区或在选区内移动标注",
    },
    ActionLabel {
        id: ActionId::Shapes,
        zh: "形状",
        icon: IconId::Shapes,
        tip: "矩形、椭圆、箭头",
    },
    ActionLabel {
        id: ActionId::Pen,
        zh: "画笔",
        icon: IconId::Pen,
        tip: "自由画笔",
    },
    ActionLabel {
        id: ActionId::Highlight,
        zh: "高亮",
        icon: IconId::Highlight,
        tip: "半透明高亮笔",
    },
    ActionLabel {
        id: ActionId::Mosaic,
        zh: "马赛克",
        icon: IconId::Mosaic,
        tip: "对选区内容打码",
    },
    ActionLabel {
        id: ActionId::Picker,
        zh: "取色",
        icon: IconId::Picker,
        tip: "拾取屏幕颜色并复制色值",
    },
    ActionLabel {
        id: ActionId::TextAnnotate,
        zh: "文字标注",
        icon: IconId::Text,
        tip: "在选区里输入文字",
    },
    ActionLabel {
        id: ActionId::NumberAnnotate,
        zh: "序号",
        icon: IconId::Number,
        tip: "按顺序放置序号标记",
    },
    ActionLabel {
        id: ActionId::Search,
        zh: "搜索",
        icon: IconId::Search,
        tip: "搜索历史内容",
    },
    ActionLabel {
        id: ActionId::Layout,
        zh: "切换布局",
        icon: IconId::Layout,
        tip: "在列表与卡片视图间切换",
    },
    ActionLabel {
        id: ActionId::More,
        zh: "更多",
        icon: IconId::More,
        tip: "更多操作",
    },
    ActionLabel {
        id: ActionId::Settings,
        zh: "设置",
        icon: IconId::Settings,
        tip: "打开设置",
    },
    ActionLabel {
        id: ActionId::Fullscreen,
        zh: "当前屏截图",
        icon: IconId::Fullscreen,
        tip: "选中当前显示器整屏",
    },
    ActionLabel {
        id: ActionId::VirtualDesktop,
        zh: "虚拟桌面",
        icon: IconId::Display,
        tip: "选中所有显示器",
    },
    ActionLabel {
        id: ActionId::FilterAll,
        zh: "全部",
        icon: IconId::Database,
        tip: "显示全部历史",
    },
    ActionLabel {
        id: ActionId::FilterText,
        zh: "文本",
        icon: IconId::Text,
        tip: "只显示文本",
    },
    ActionLabel {
        id: ActionId::FilterImage,
        zh: "图片",
        icon: IconId::Image,
        tip: "只显示图片",
    },
    ActionLabel {
        id: ActionId::FilterFiles,
        zh: "文件",
        icon: IconId::Files,
        tip: "只显示文件路径",
    },
    ActionLabel {
        id: ActionId::FilterPinned,
        zh: "置顶",
        icon: IconId::Pin,
        tip: "只显示置顶条目",
    },
    ActionLabel {
        id: ActionId::Gallery,
        zh: "图库",
        icon: IconId::StarOutline,
        tip: "收藏图库与表情入口",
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
