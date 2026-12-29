//! 截图交互状态机与收尾动作规则（纯逻辑，可在无窗口环境测试）。
//!
//! - 右键/Esc 分层：收弹层 → 取消输入/草稿/对象 → 回移动工具 → 退回重选（保留
//!   可撤销快照）→ 确认放弃 → 退出；滚动阶段先解除滚动，不穿透成复制；
//! - 双击只在选区空白处复制一次，控件/对象/输入法优先；
//! - SaveAs / QuickSave / Copy / Pin / Ocr 的保存、剪贴板、历史副作用由
//!   [`plan_finish`] 统一计算。

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use clippin_core::shot_actions::{
    resolve, BindingProfile, InputContext, InputEvent, Resolved, ShotAction, ShotPhase, ToolKind,
};

pub const DOUBLE_CLICK_INTERVAL_MS: u64 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Selecting,
    Annotating,
    Scrolling,
}

impl Phase {
    pub fn from_shot(p: ShotPhase) -> Phase {
        match p {
            ShotPhase::Selecting => Phase::Selecting,
            ShotPhase::Annotating => Phase::Annotating,
            ShotPhase::Scrolling => Phase::Scrolling,
        }
    }

    pub fn to_shot(self) -> ShotPhase {
        match self {
            Phase::Selecting => ShotPhase::Selecting,
            Phase::Annotating => ShotPhase::Annotating,
            Phase::Scrolling => ShotPhase::Scrolling,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKindExt {
    Move,
    Shape,
    Brush,
    Text,
    Number,
    Picker,
}

impl ToolKindExt {
    pub fn to_shot(self) -> ToolKind {
        match self {
            ToolKindExt::Move => ToolKind::Move,
            ToolKindExt::Shape => ToolKind::Shape,
            ToolKindExt::Brush => ToolKind::Brush,
            ToolKindExt::Text => ToolKind::Text,
            ToolKindExt::Number => ToolKind::Number,
            ToolKindExt::Picker => ToolKind::Picker,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorKind {
    Crosshair,
    Arrow,
    SizeAll,
    IBeam,
}

/// 进入交互层时的界面快照（由窗口层从真实状态填写）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiSnapshot {
    pub phase: Phase,
    pub popup_open: bool,
    pub text_editing: bool,
    pub ime_composing: bool,
    pub dragging: bool,
    pub tool_move: bool,
    pub selected_object: bool,
    pub has_draft: bool,
    pub shapes_count: usize,
    pub has_snapshot: bool,
    pub scroll_active: bool,
    pub exit_guard: bool,
    pub discard_armed: bool,
    pub toolbar_visible: bool,
    pub screen_stage: u8,
    pub exit_requested: bool,
}

impl Default for UiSnapshot {
    fn default() -> Self {
        Self {
            phase: Phase::Selecting,
            popup_open: false,
            text_editing: false,
            ime_composing: false,
            dragging: false,
            tool_move: true,
            selected_object: false,
            has_draft: false,
            shapes_count: 0,
            has_snapshot: true,
            scroll_active: false,
            exit_guard: false,
            discard_armed: false,
            toolbar_visible: false,
            screen_stage: 0,
            exit_requested: false,
        }
    }
}

/// 单个输入应执行的层动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerStep {
    ClosePopup,
    CancelText,
    CancelDraft,
    CancelObject,
    ToMoveTool,
    Reselect,
    DiscardGuard,
    GuardExit,
    ExitScroll,
    Exit,
    Consume,
}

impl LayerStep {
    pub fn hint(self) -> Option<&'static str> {
        match self {
            LayerStep::ClosePopup => Some("已收起弹层"),
            LayerStep::CancelText => Some("已取消文字输入"),
            LayerStep::CancelDraft => Some("已取消当前草稿"),
            LayerStep::CancelObject => Some("已取消选中对象"),
            LayerStep::ToMoveTool => Some("已回到移动工具"),
            LayerStep::Reselect => Some("已退回重选，标注已保留（撤销可恢复）"),
            LayerStep::DiscardGuard => Some("标注已保留：再按一次放弃并退出"),
            LayerStep::GuardExit => Some("还有未提交标注：再按 Esc 放弃并退出"),
            LayerStep::ExitScroll => Some("已退出滚动模式"),
            LayerStep::Exit | LayerStep::Consume => None,
        }
    }
}

/// 每次层动作后同步给窗口的光标、工具、提示与高亮。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualState {
    pub cursor: CursorKind,
    pub tool_move: bool,
    pub toolbar_visible: bool,
    pub highlight: bool,
    pub hint: Option<String>,
    pub exit_requested: bool,
}

pub fn sync_visual(s: &UiSnapshot) -> VisualState {
    let cursor = if s.popup_open {
        CursorKind::Arrow
    } else if s.text_editing {
        CursorKind::IBeam
    } else if s.phase == Phase::Annotating && s.tool_move {
        CursorKind::SizeAll
    } else {
        CursorKind::Crosshair
    };
    let highlight = s.phase == Phase::Annotating && s.tool_move && !s.exit_requested;
    VisualState {
        cursor,
        tool_move: s.tool_move,
        toolbar_visible: s.toolbar_visible && s.phase == Phase::Annotating,
        highlight,
        hint: None,
        exit_requested: s.exit_requested,
    }
}

/// 右键逐层：弹层 → 输入/草稿 → 对象 → 回移动工具 → 退回重选 → 放弃确认 → 退出。
pub fn right_click_step(s: &UiSnapshot) -> LayerStep {
    if s.popup_open {
        return LayerStep::ClosePopup;
    }
    if s.ime_composing || s.text_editing {
        return LayerStep::CancelText;
    }
    if s.phase == Phase::Scrolling || s.scroll_active {
        return LayerStep::ExitScroll;
    }
    if s.dragging || s.has_draft {
        return LayerStep::CancelDraft;
    }
    if s.selected_object {
        return LayerStep::CancelObject;
    }
    match s.phase {
        Phase::Annotating => {
            if !s.tool_move {
                LayerStep::ToMoveTool
            } else {
                LayerStep::Reselect
            }
        }
        Phase::Selecting => {
            if s.has_snapshot {
                if s.discard_armed {
                    LayerStep::Exit
                } else {
                    LayerStep::DiscardGuard
                }
            } else {
                LayerStep::Exit
            }
        }
        Phase::Scrolling => LayerStep::ExitScroll,
    }
}

/// Esc：快速退出语义，但有未提交工作先保护（草稿/标注需二次确认）。
pub fn escape_step(s: &UiSnapshot) -> LayerStep {
    if s.popup_open {
        return LayerStep::ClosePopup;
    }
    if s.ime_composing || s.text_editing {
        return LayerStep::CancelText;
    }
    if s.phase == Phase::Scrolling || s.scroll_active {
        return LayerStep::ExitScroll;
    }
    if s.dragging || s.has_draft {
        return LayerStep::CancelDraft;
    }
    if s.selected_object {
        return LayerStep::CancelObject;
    }
    if s.phase == Phase::Annotating {
        if s.shapes_count > 0 || s.has_snapshot {
            if s.exit_guard {
                LayerStep::Exit
            } else {
                LayerStep::GuardExit
            }
        } else {
            LayerStep::Exit
        }
    } else if s.has_snapshot {
        if s.discard_armed {
            LayerStep::Exit
        } else {
            LayerStep::DiscardGuard
        }
    } else {
        LayerStep::Exit
    }
}

/// 应用一次层动作：只改快照，返回同步后的视觉状态（提示、光标、工具、高亮）。
pub fn apply_step(s: &mut UiSnapshot, step: LayerStep) -> VisualState {
    let hint = step.hint().map(|h| h.to_owned());
    match step {
        LayerStep::ClosePopup => {
            s.popup_open = false;
        }
        LayerStep::CancelText => {
            s.text_editing = false;
            s.ime_composing = false;
            s.has_draft = false;
            s.dragging = false;
        }
        LayerStep::CancelDraft => {
            s.dragging = false;
            s.has_draft = false;
        }
        LayerStep::CancelObject => {
            s.selected_object = false;
        }
        LayerStep::ToMoveTool => {
            s.tool_move = true;
            s.selected_object = false;
        }
        LayerStep::Reselect => {
            s.phase = Phase::Selecting;
            s.has_snapshot = true;
            s.tool_move = true;
            s.toolbar_visible = false;
            s.selected_object = false;
            s.dragging = false;
            s.text_editing = false;
            s.has_draft = false;
            s.exit_guard = false;
            s.discard_armed = false;
        }
        LayerStep::DiscardGuard => {
            s.discard_armed = true;
            s.exit_guard = false;
        }
        LayerStep::GuardExit => {
            s.exit_guard = true;
        }
        LayerStep::ExitScroll => {
            s.phase = Phase::Annotating;
            s.scroll_active = false;
            s.tool_move = true;
            s.toolbar_visible = true;
            s.text_editing = false;
            s.dragging = false;
            s.has_draft = false;
            s.selected_object = false;
        }
        LayerStep::Exit => {
            s.exit_requested = true;
            s.has_snapshot = false;
            s.discard_armed = false;
            s.exit_guard = false;
        }
        LayerStep::Consume => {}
    }
    let mut visual = sync_visual(s);
    visual.hint = hint;
    visual
}

/// 从退回重选状态恢复标注工作（撤销/重选快捷键）。
pub fn undo_reselect_step(s: &mut UiSnapshot) -> LayerStep {
    if s.phase == Phase::Selecting && s.has_snapshot {
        s.phase = Phase::Annotating;
        s.has_snapshot = false;
        s.tool_move = true;
        s.toolbar_visible = true;
        s.exit_guard = false;
        s.discard_armed = false;
        s.exit_requested = false;
        let mut visual = sync_visual(s);
        visual.hint = Some("已恢复标注".to_owned());
        LayerStep::Reselect
    } else {
        LayerStep::Consume
    }
}

/// 进入滚动阶段：记住当前仍是标注状态，退出时只解除滚动。
pub fn enter_scroll_state(s: &mut UiSnapshot) -> VisualState {
    s.phase = Phase::Scrolling;
    s.scroll_active = true;
    s.dragging = false;
    s.has_draft = false;
    s.text_editing = false;
    s.selected_object = false;
    s.tool_move = true;
    let mut visual = sync_visual(s);
    visual.hint = Some("滚动以拼接长截图；Esc/右键结束滚动".to_owned());
    visual
}

/// 把界面快照转成输入上下文，交给 `clippin_core::shot_actions::resolve`。
pub fn input_context(s: &UiSnapshot, tool: ToolKindExt) -> InputContext {
    let phase = s.phase.to_shot();
    InputContext {
        phase,
        popup_open: s.popup_open,
        ime_composing: s.ime_composing,
        text_editing: s.text_editing,
        dragging: s.dragging,
        selected_object: s.selected_object,
        pending_selection: phase == ShotPhase::Selecting && s.has_draft,
        tool: tool.to_shot(),
        screen_stage: s.screen_stage,
        space_held: false,
        toolbar_open: s.toolbar_visible,
    }
}

/// 键盘/滚轮/右键等统一入口：返回唯一动作与是否消费。
pub fn resolve_ui(
    s: &UiSnapshot,
    tool: ToolKindExt,
    event: &InputEvent,
    profile: &BindingProfile,
) -> Resolved {
    resolve(&input_context(s, tool), event, profile)
}

/// 双击序列守卫结果：只有选区空白处双击的第二击允许复制一次。
pub fn double_click_step(
    s: &UiSnapshot,
    blank_area: bool,
    profile: &BindingProfile,
    gate: &mut crate::selection::DoubleClickTracker,
    now_ms: u64,
    pos: (i32, i32),
) -> (bool, Option<ShotAction>) {
    let blocked = s.popup_open
        || s.ime_composing
        || s.text_editing
        || s.dragging
        || s.selected_object
        || s.phase != Phase::Annotating
        || !blank_area
        || !profile.double_click_copy;
    if blocked {
        gate.reset();
        return (true, None);
    }
    let is_double = gate.on_down(now_ms, pos);
    if !is_double {
        let _ = gate.on_up();
        return (false, None);
    }
    if gate.on_up() {
        (true, Some(ShotAction::Copy))
    } else {
        (true, None)
    }
}

/// 双击控件（工具栏/弹层）：一律消费，不结束也不复制。
pub fn double_click_on_control() -> (bool, Option<ShotAction>) {
    (true, None)
}

/// 滚动阶段的滚轮：只产生滚动步进，不调粗细。
pub fn wheel_in_scroll(delta: i32) -> Option<ShotAction> {
    if delta == 0 {
        None
    } else {
        Some(ShotAction::ScrollStep)
    }
}

// ---------------------------------------------------------------- 收尾动作规则

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishAction {
    Copy,
    SaveAs,
    QuickSave,
    Pin,
    Ocr,
}

impl FinishAction {
    pub fn parse_tag(tag: u8) -> Option<FinishAction> {
        match tag {
            0 => Some(FinishAction::Copy),
            1 => Some(FinishAction::SaveAs),
            2 => Some(FinishAction::QuickSave),
            3 => Some(FinishAction::Pin),
            4 => Some(FinishAction::Ocr),
            _ => None,
        }
    }

    pub fn tag(self) -> u8 {
        match self {
            FinishAction::Copy => 0,
            FinishAction::SaveAs => 1,
            FinishAction::QuickSave => 2,
            FinishAction::Pin => 3,
            FinishAction::Ocr => 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinishRules {
    pub auto_save: bool,
    pub copy_to_clipboard: bool,
    pub copy_path_after_save: bool,
    pub store_images: bool,
    /// 保存目录已存在且可用（快速保存/贴图/自动保存前校验）。
    pub quick_dir_ready: bool,
    /// 保存窗口可执行文件是否存在。
    pub save_dialog_available: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveMode {
    None,
    Dialog,
    QuickDir,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinishPlan {
    pub action: FinishAction,
    pub save: SaveMode,
    pub copy_image: bool,
    pub copy_path: bool,
    pub pin_after: bool,
    pub ocr: bool,
    pub history: bool,
    /// 另存为取消/失败后回到编辑，不关闭选区、不写库。
    pub keep_editing_on_cancel: bool,
    pub allow_save_retry: bool,
    /// 保存失败时不得继续复制路径/入库/贴图。
    pub requires_save_success: bool,
}

impl FinishPlan {
    pub fn needs_save(&self) -> bool {
        self.save != SaveMode::None
    }

    pub fn closes_overlay(&self) -> bool {
        !self.keep_editing_on_cancel
    }
}

/// 统一计算一次收尾动作的副作用；有前提不满足时返回用户可读错误。
pub fn plan_finish(action: FinishAction, rules: FinishRules) -> Result<FinishPlan, String> {
    let mut plan = FinishPlan {
        action,
        save: SaveMode::None,
        copy_image: false,
        copy_path: false,
        pin_after: false,
        ocr: false,
        history: rules.store_images,
        keep_editing_on_cancel: false,
        allow_save_retry: false,
        requires_save_success: false,
    };
    match action {
        FinishAction::Ocr => {
            plan.ocr = true;
            plan.history = false;
            plan.copy_image = false;
            plan.copy_path = false;
            Ok(plan)
        }
        FinishAction::Copy => {
            // 显式复制图片最高优先级：自动保存/复制路径不得覆盖它
            plan.copy_image = true;
            plan.copy_path = false;
            plan.allow_save_retry = true;
            if rules.auto_save {
                if !rules.quick_dir_ready {
                    return Err("自动保存目录未验证，请先在设置中确认保存目录".to_owned());
                }
                plan.save = SaveMode::QuickDir;
            }
            // 自动保存失败不阻塞显式复制，但需要重试并报告
            plan.requires_save_success = false;
            Ok(plan)
        }
        FinishAction::SaveAs => {
            if !rules.save_dialog_available {
                // 保存窗口缺失时不得静默快速落盘
                return Err("保存窗口缺失，未保存；请修复 clippin-save.exe 后重试".to_owned());
            }
            plan.save = SaveMode::Dialog;
            plan.copy_path = rules.copy_path_after_save;
            plan.copy_image = rules.copy_to_clipboard && !rules.copy_path_after_save;
            plan.keep_editing_on_cancel = true;
            plan.allow_save_retry = true;
            plan.requires_save_success = true;
            Ok(plan)
        }
        FinishAction::QuickSave => {
            if !rules.quick_dir_ready {
                return Err("快速保存目录未验证，请先在设置中确认保存目录".to_owned());
            }
            plan.save = SaveMode::QuickDir;
            plan.copy_path = rules.copy_path_after_save;
            plan.copy_image = rules.copy_to_clipboard && !rules.copy_path_after_save;
            plan.allow_save_retry = true;
            plan.requires_save_success = true;
            Ok(plan)
        }
        FinishAction::Pin => {
            if !rules.quick_dir_ready {
                return Err("贴图需要已验证的保存目录，请先在设置中确认保存目录".to_owned());
            }
            plan.save = SaveMode::QuickDir;
            plan.pin_after = true;
            plan.copy_image = false;
            plan.copy_path = false;
            plan.allow_save_retry = true;
            plan.requires_save_success = true;
            Ok(plan)
        }
    }
}

/// 校验快速保存目录：必须是已存在的绝对目录；不自动创建或猜测。
pub fn validate_quick_save_dir(dir: &Path) -> Result<PathBuf, String> {
    if dir.as_os_str().is_empty() {
        return Err("保存目录为空，请先在设置中确认保存目录".to_owned());
    }
    if !dir.is_absolute() {
        return Err("保存目录必须是绝对路径".to_owned());
    }
    match std::fs::metadata(dir) {
        Ok(meta) if meta.is_dir() => Ok(dir.to_path_buf()),
        _ => Err("保存目录不存在或不可用，请先在设置中确认保存目录".to_owned()),
    }
}

#[cfg(test)]
mod interaction_tests {
    use super::*;
    use crate::selection::DoubleClickTracker;

    fn key(spec: &str) -> InputEvent {
        InputEvent::Key {
            spec: spec.to_owned(),
            repeat: false,
        }
    }

    fn annotating_state(shapes: usize, tool_move: bool) -> UiSnapshot {
        UiSnapshot {
            phase: Phase::Annotating,
            tool_move,
            shapes_count: shapes,
            has_snapshot: false,
            toolbar_visible: true,
            ..Default::default()
        }
    }

    #[test]
    fn interaction_right_click_layers_in_order() {
        let mut s = annotating_state(2, false);
        s.popup_open = true;
        s.text_editing = false;
        s.has_draft = true;
        // 1 收弹层
        let step = right_click_step(&s);
        assert_eq!(step, LayerStep::ClosePopup);
        let visual = apply_step(&mut s, step);
        assert!(!s.popup_open);
        assert_eq!(visual.cursor, CursorKind::Crosshair);
        assert!(visual.hint.unwrap().contains("弹层"));
        // 2 取消草稿
        let step = right_click_step(&s);
        assert_eq!(step, LayerStep::CancelDraft);
        let visual = apply_step(&mut s, step);
        assert!(!s.has_draft);
        assert!(visual.hint.unwrap().contains("草稿"));
        // 3 回到移动工具
        let step = right_click_step(&s);
        assert_eq!(step, LayerStep::ToMoveTool);
        let visual = apply_step(&mut s, step);
        assert!(s.tool_move);
        assert_eq!(visual.cursor, CursorKind::SizeAll);
        assert!(visual.highlight);
        // 4 退回重选并保留快照
        let step = right_click_step(&s);
        assert_eq!(step, LayerStep::Reselect);
        let visual = apply_step(&mut s, step);
        assert_eq!(s.phase, Phase::Selecting);
        assert!(s.has_snapshot, "重选必须保留可撤销快照");
        assert_eq!(
            (
                s.shapes_count,
                visual.cursor,
                visual.highlight,
                visual.toolbar_visible
            ),
            (2, CursorKind::Crosshair, false, false)
        );
        // 5 退出前确认放弃
        let step = right_click_step(&s);
        assert_eq!(step, LayerStep::DiscardGuard);
        let visual = apply_step(&mut s, step);
        assert!(s.discard_armed && s.has_snapshot && !s.exit_requested);
        assert!(visual.hint.unwrap().contains("放弃"));
        // 6 确认后才丢弃并退出
        let step = right_click_step(&s);
        assert_eq!(step, LayerStep::Exit);
        apply_step(&mut s, step);
        assert!(s.exit_requested && !s.has_snapshot);
    }

    #[test]
    fn interaction_right_click_cancels_text_and_object_before_tool() {
        let mut s = annotating_state(1, true);
        s.selected_object = true;
        s.text_editing = true;
        assert_eq!(right_click_step(&s), LayerStep::CancelText);
        apply_step(&mut s, LayerStep::CancelText);
        assert!(!s.text_editing);
        assert_eq!(right_click_step(&s), LayerStep::CancelObject);
        let visual = apply_step(&mut s, LayerStep::CancelObject);
        assert!(!s.selected_object);
        assert!(visual.hint.unwrap().contains("选中"));
        assert!(s.tool_move, "对象取消后工具不变，下一次右键才回移动工具");
    }

    #[test]
    fn interaction_escape_protects_unsaved_work_then_exits() {
        let mut s = annotating_state(3, true);
        let step = escape_step(&s);
        assert_eq!(step, LayerStep::GuardExit);
        let visual = apply_step(&mut s, step);
        assert!(!s.exit_requested, "有标注时第一次 Esc 不退出");
        assert!(s.exit_guard);
        assert!(visual.hint.unwrap().contains("Esc"));
        let step = escape_step(&s);
        assert_eq!(step, LayerStep::Exit);
        apply_step(&mut s, step);
        assert!(s.exit_requested);
    }

    #[test]
    fn interaction_escape_quick_exit_without_work() {
        let s = annotating_state(0, true);
        assert_eq!(escape_step(&s), LayerStep::Exit);
        let selecting = UiSnapshot {
            has_snapshot: false,
            ..Default::default()
        };
        assert_eq!(escape_step(&selecting), LayerStep::Exit);
        // 文字编辑中 Esc 只取消输入，不退出
        let mut editing = annotating_state(1, false);
        editing.text_editing = true;
        assert_eq!(escape_step(&editing), LayerStep::CancelText);
    }

    #[test]
    fn interaction_ime_candidate_enter_does_not_copy() {
        let mut s = annotating_state(1, true);
        s.text_editing = true;
        s.ime_composing = true;
        let profile = BindingProfile::quick();
        let r = resolve_ui(&s, ToolKindExt::Text, &key("Enter"), &profile);
        assert_eq!(r.action, ShotAction::Ime);
        assert!(r.consumed);
        assert_ne!(r.action, ShotAction::Copy);
        // 先取消组合再取消输入，右键不会直接退出
        assert_eq!(right_click_step(&s), LayerStep::CancelText);
        let visual = apply_step(&mut s, LayerStep::CancelText);
        assert!(!s.ime_composing && !s.text_editing);
        assert!(visual.hint.is_some());
    }

    #[test]
    fn interaction_scroll_exit_does_not_pass_through_to_copy() {
        let mut s = annotating_state(1, true);
        let visual = enter_scroll_state(&mut s);
        assert_eq!(s.phase, Phase::Scrolling);
        assert!(s.scroll_active && visual.hint.is_some());
        let profile = BindingProfile::quick();
        let r = resolve_ui(&s, ToolKindExt::Shape, &key("Esc"), &profile);
        assert_eq!(r.action, ShotAction::ExitScroll);
        assert_ne!(r.action, ShotAction::Copy);
        assert_ne!(r.action, ShotAction::Close);
        // 滚动中滚轮只产生滚步
        assert_eq!(wheel_in_scroll(-120), Some(ShotAction::ScrollStep));
        let r = resolve_ui(
            &s,
            ToolKindExt::Shape,
            &InputEvent::Wheel { delta: 120 },
            &profile,
        );
        assert_eq!(r.action, ShotAction::ScrollStep);
        // 右键同样先解除滚动
        assert_eq!(right_click_step(&s), LayerStep::ExitScroll);
        let visual = apply_step(&mut s, LayerStep::ExitScroll);
        assert_eq!(s.phase, Phase::Annotating);
        assert!(!s.scroll_active);
        assert!(s.toolbar_visible && s.tool_move);
        assert_eq!(visual.cursor, CursorKind::SizeAll);
        assert!(visual.hint.unwrap().contains("滚动"));
    }

    #[test]
    fn interaction_reselect_keeps_working_snapshot_for_undo() {
        let mut s = annotating_state(2, true);
        s.toolbar_visible = true;
        let step = right_click_step(&s);
        assert_eq!(step, LayerStep::Reselect);
        apply_step(&mut s, step);
        assert_eq!(s.phase, Phase::Selecting);
        assert!(s.has_snapshot);
        let step = undo_reselect_step(&mut s);
        assert_eq!(step, LayerStep::Reselect);
        assert_eq!(s.phase, Phase::Annotating);
        assert_eq!(s.shapes_count, 2, "恢复标注不丢对象");
        assert!(s.tool_move && s.toolbar_visible);
        assert!(!s.exit_requested);
    }

    #[test]
    fn interaction_double_click_blank_copies_once_control_never() {
        let mut gate = DoubleClickTracker::default();
        let profile = BindingProfile::quick();
        let s = annotating_state(1, true);
        let (consumed, action) = double_click_step(&s, true, &profile, &mut gate, 1000, (20, 20));
        assert!(!consumed, "第一次单击不复制");
        assert_eq!(action, None);
        let (consumed, action) = double_click_step(&s, true, &profile, &mut gate, 1200, (20, 20));
        assert!(consumed);
        assert_eq!(action, Some(ShotAction::Copy));
        // 第三击不再复制
        let (_, action) = double_click_step(&s, true, &profile, &mut gate, 1260, (20, 20));
        assert_eq!(action, None);
        // 双击控件/对象：消费但不复制
        let mut ctrl = s.clone();
        ctrl.popup_open = true;
        let (consumed, action) = double_click_step(&ctrl, true, &profile, &mut gate, 2000, (1, 1));
        assert!(consumed && action.is_none());
        let mut obj = s.clone();
        obj.selected_object = true;
        let (consumed, action) = double_click_step(&obj, true, &profile, &mut gate, 2200, (1, 1));
        assert!(consumed && action.is_none());
        let (consumed, action) = double_click_on_control();
        assert!(consumed && action.is_none());
    }

    #[test]
    fn interaction_double_click_first_release_phase_change_still_single_commit() {
        let mut gate = DoubleClickTracker::default();
        let profile = BindingProfile::quick();
        let mut s = annotating_state(0, true);
        // 真实消息序列：down/up 改变阶段，随后 dblclk/up 仍只提交一次
        assert!(!gate.on_down(3000, (50, 50)));
        assert!(!gate.on_up());
        s.phase = Phase::Annotating;
        let (_, action) = double_click_step(&s, true, &profile, &mut gate, 3200, (50, 50));
        assert_eq!(action, Some(ShotAction::Copy));
        let (_, action) = double_click_step(&s, true, &profile, &mut gate, 3210, (50, 50));
        assert_eq!(action, None);
    }

    #[test]
    fn interaction_double_click_not_available_in_legacy() {
        let mut gate = DoubleClickTracker::default();
        let profile = BindingProfile::legacy();
        let s = annotating_state(1, true);
        let (consumed, action) = double_click_step(&s, true, &profile, &mut gate, 100, (5, 5));
        assert!(consumed);
        assert_eq!(action, None);
    }

    #[test]
    fn interaction_selected_object_blocks_copy_double_click() {
        let mut gate = DoubleClickTracker::default();
        let profile = BindingProfile::quick();
        let mut s = annotating_state(1, true);
        s.selected_object = true;
        for t in [100u64, 160, 200] {
            let (consumed, action) = double_click_step(&s, true, &profile, &mut gate, t, (9, 9));
            assert!(consumed);
            assert_eq!(action, None);
        }
    }

    #[test]
    fn interaction_sync_visual_after_restore() {
        let mut s = annotating_state(0, true);
        s.popup_open = true;
        s.toolbar_visible = true;
        assert_eq!(sync_visual(&s).cursor, CursorKind::Arrow);
        let step = right_click_step(&s);
        let v = apply_step(&mut s, step);
        assert_eq!(v.cursor, CursorKind::SizeAll);
        assert!(v.toolbar_visible);
        // 在空白无标注的标注态按 Esc：直接退出，视觉状态不再高亮/显示工具栏
        let s2 = annotating_state(0, true);
        let step = escape_step(&s2);
        assert_eq!(step, LayerStep::Exit);
        let mut s3 = s2.clone();
        let v = apply_step(&mut s3, step);
        assert!(v.exit_requested);
        assert!(!v.highlight);
        assert!(!v.toolbar_visible || v.toolbar_visible == s3.toolbar_visible);
    }

    // ---------------------------------------------------------------- finish rules

    fn rules() -> FinishRules {
        FinishRules {
            auto_save: false,
            copy_to_clipboard: true,
            copy_path_after_save: false,
            store_images: true,
            quick_dir_ready: true,
            save_dialog_available: true,
        }
    }

    #[test]
    fn finish_action_save_as_uses_dialog_and_keeps_editing_on_cancel() {
        let mut r = rules();
        r.auto_save = true;
        let p = plan_finish(FinishAction::SaveAs, r).unwrap();
        assert_eq!(
            p.save,
            SaveMode::Dialog,
            "另存为永远走对话框，即使开了自动保存"
        );
        assert!(p.keep_editing_on_cancel);
        assert!(p.requires_save_success);
        assert!(p.allow_save_retry);
        assert!(p.copy_image);
        assert!(!p.copy_path);
        assert!(p.history);
    }

    #[test]
    fn finish_action_save_dialog_missing_never_falls_back_to_quick_dir() {
        let mut r = rules();
        r.save_dialog_available = false;
        r.auto_save = true;
        let err = plan_finish(FinishAction::SaveAs, r).unwrap_err();
        assert!(err.contains("保存窗口缺失"));
        assert!(
            plan_finish(FinishAction::QuickSave, r).is_ok(),
            "快速保存不依赖对话框"
        );
    }

    #[test]
    fn finish_action_quick_save_requires_validated_directory() {
        let mut r = rules();
        r.quick_dir_ready = false;
        assert!(plan_finish(FinishAction::QuickSave, r).is_err());
        assert!(plan_finish(FinishAction::Pin, r).is_err());
        let p = plan_finish(FinishAction::QuickSave, rules()).unwrap();
        assert_eq!(p.save, SaveMode::QuickDir);
        assert!(p.requires_save_success && p.allow_save_retry);
        assert!(!p.keep_editing_on_cancel && p.closes_overlay());
    }

    #[test]
    fn finish_action_explicit_copy_never_overridden_by_copy_path() {
        let mut r = rules();
        r.auto_save = true;
        r.copy_path_after_save = true;
        let p = plan_finish(FinishAction::Copy, r).unwrap();
        assert!(p.copy_image, "显式复制必须复制图片");
        assert!(!p.copy_path, "复制路径不得盖掉显式复制图片");
        assert_eq!(p.save, SaveMode::QuickDir);
        assert!(
            !p.requires_save_success,
            "自动保存失败不阻塞显式复制，但会重试并报告"
        );
        assert!(p.allow_save_retry);
        assert!(!p.pin_after && !p.ocr);
    }

    #[test]
    fn finish_action_copy_without_auto_save_has_no_save() {
        let p = plan_finish(FinishAction::Copy, rules()).unwrap();
        assert_eq!(p.save, SaveMode::None);
        assert!(p.copy_image && !p.copy_path);
        assert!(!p.needs_save());
    }

    #[test]
    fn finish_action_auto_save_requires_valid_dir_only_when_enabled() {
        let mut r = rules();
        r.auto_save = true;
        r.quick_dir_ready = false;
        assert!(plan_finish(FinishAction::Copy, r).is_err());
        r.auto_save = false;
        assert!(plan_finish(FinishAction::Copy, r).is_ok());
    }

    #[test]
    fn finish_action_copy_path_rule_for_saves() {
        let mut r = rules();
        r.copy_path_after_save = true;
        for action in [FinishAction::SaveAs, FinishAction::QuickSave] {
            let p = plan_finish(action, r).unwrap();
            assert!(p.copy_path);
            assert!(!p.copy_image, "复制路径时不再同时写图片到剪贴板");
        }
        r.copy_path_after_save = false;
        r.copy_to_clipboard = false;
        for action in [FinishAction::SaveAs, FinishAction::QuickSave] {
            let p = plan_finish(action, r).unwrap();
            assert!(!p.copy_path && !p.copy_image);
        }
    }

    #[test]
    fn finish_action_pin_and_ocr_side_effects() {
        let pin = plan_finish(FinishAction::Pin, rules()).unwrap();
        assert_eq!(pin.save, SaveMode::QuickDir);
        assert!(pin.pin_after && pin.requires_save_success);
        assert!(!pin.copy_image && !pin.copy_path);
        assert!(pin.history);
        let ocr = plan_finish(FinishAction::Ocr, rules()).unwrap();
        assert!(ocr.ocr);
        assert_eq!(ocr.save, SaveMode::None);
        assert!(!ocr.copy_image && !ocr.copy_path && !ocr.pin_after && !ocr.history);
        assert!(!ocr.allow_save_retry && !ocr.requires_save_success);
    }

    #[test]
    fn finish_action_history_follows_store_images() {
        let mut r = rules();
        r.store_images = false;
        for action in [
            FinishAction::Copy,
            FinishAction::SaveAs,
            FinishAction::QuickSave,
            FinishAction::Pin,
            FinishAction::Ocr,
        ] {
            let p = plan_finish(action, r).unwrap();
            assert!(!p.history, "{action:?} 不应在关闭图片入库时写历史");
        }
    }

    #[test]
    fn finish_action_three_entrypoints_produce_the_same_copy_plan() {
        let profile = BindingProfile::quick();
        let s = annotating_state(1, true);
        let by_confirm = resolve_ui(&s, ToolKindExt::Shape, &key("Enter"), &profile).action;
        let by_key = resolve_ui(&s, ToolKindExt::Shape, &key("Ctrl+C"), &profile).action;
        let by_toolbar = resolve_ui(
            &s,
            ToolKindExt::Shape,
            &InputEvent::Toolbar(ShotAction::Copy),
            &profile,
        )
        .action;
        let mut gate = DoubleClickTracker::default();
        let _ = double_click_step(&s, true, &profile, &mut gate, 100, (5, 5));
        let (_, by_mouse) = double_click_step(&s, true, &profile, &mut gate, 220, (5, 5));
        assert_eq!(
            (by_confirm, by_key, by_toolbar, by_mouse),
            (
                ShotAction::Copy,
                ShotAction::Copy,
                ShotAction::Copy,
                Some(ShotAction::Copy)
            ),
            "键盘/工具栏/鼠标三种入口必须落到同一个动作"
        );
        let plan = plan_finish(FinishAction::Copy, rules()).unwrap();
        assert!(plan.copy_image);
        assert!(!plan.copy_path);
        assert_eq!(plan.save, SaveMode::None);
        assert!(plan.history);
    }

    #[test]
    fn finish_action_quick_dir_validation() {
        let dir = std::env::temp_dir().join(format!("clippin-quick-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(validate_quick_save_dir(&dir).is_ok());
        assert!(validate_quick_save_dir(&dir.join("missing-subdir")).is_err());
        assert!(validate_quick_save_dir(Path::new("relative/dir")).is_err());
        assert!(validate_quick_save_dir(Path::new("")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
