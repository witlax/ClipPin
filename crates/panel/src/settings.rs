//! 设置页：Windows 11 Fluent 风格分组卡片布局（左侧导航轨道 + 右侧表面卡片组）。
//!
//! 交互原则：**改了就生效**。没有保存按钮，改动停手 400ms 自动落盘，
//! 再通过 IPC 让 daemon 重新注册热键；热键格式不对或和别的程序冲突时不落盘，
//! 只在行内提示，避免把用户敲到一半的组合键写进配置。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use eframe::egui;
use clippin_core::config::Config;
use clippin_core::shot_actions::{self, BindingProfile, ProfileId, SwitchPlan};
use clippin_core::{autostart, hotkey, shell};
use clippin_ui_kit::{Role as UiRole, Theme as UiTheme};

use crate::icons;
use crate::theme;

/// 改完到落盘之间的静默时间：打字/拖滑块时不会每帧写文件。
const APPLY_DELAY_MS: u64 = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    General,
    Capture,
    Save,
    Clipboard,
    Hotkey,
    Maintenance,
    About,
}

impl Tab {
    const ALL: [Tab; 7] = [
        Tab::General,
        Tab::Capture,
        Tab::Save,
        Tab::Clipboard,
        Tab::Hotkey,
        Tab::Maintenance,
        Tab::About,
    ];

    fn label(self) -> &'static str {
        match self {
            Tab::General => "通用",
            Tab::Capture => "截图",
            Tab::Save => "保存",
            Tab::Clipboard => "剪贴板",
            Tab::Hotkey => "热键",
            Tab::Maintenance => "维护",
            Tab::About => "关于",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Tab::General => "主题外观、字体大小与开机启动行为",
            Tab::Capture => "截图后默认动作、工具栏排序与选区遮罩",
            Tab::Save => "截图与收藏夹的默认目录、命名规则与格式",
            Tab::Clipboard => "历史保留容量、表情包压缩与隐私过滤规则",
            Tab::Hotkey => "全局唤醒热键、面板快捷键与截图动作方案",
            Tab::Maintenance => "数据目录、配置备份迁移与历史清理维护",
            Tab::About => "版本信息、开源许可与核心技术栈",
        }
    }

    fn icon(self) -> char {
        match self {
            Tab::General => icons::SLIDERS,
            Tab::Capture => icons::CROP,
            Tab::Save => icons::SAVE,
            Tab::Clipboard => icons::CLIPBOARD,
            Tab::Hotkey => icons::KEYBOARD,
            Tab::Maintenance => icons::TOOLS,
            Tab::About => icons::INFO,
        }
    }

    fn can_reset(self) -> bool {
        !matches!(self, Tab::Maintenance | Tab::About)
    }
}

/// 正在录制哪一项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rec {
    HotkeyPanel,
    HotkeyCapture,
    HotkeySearch,
    KeyPaste,
    KeyCopy,
    KeyPin,
    KeyDelete,
    KeyClose,
    ShotConfirm,
    ShotCopy,
    ShotSave,
    ShotPin,
    ShotScroll,
    ShotUndo,
    ShotRedo,
    ShotBack,
    ShotClose,
    /// 新方案可选绑定：快速保存 / 识别 / 当前屏
    ShotQuickSave,
    ShotOcr,
    ShotScreen,
}

pub struct SettingsState {
    /// 编辑中的副本（改动停手 400ms 后以字段补丁提交给 daemon）。
    pub draft: Config,
    /// 上一次「确认生效」的内容，用来判断有没有改动；只有应用成功才更新。
    pub saved: Config,
    pub status: Option<(String, bool)>,
    pub recording: Option<Rec>,
    pub tab: Tab,
    /// 与 daemon 配置服务对齐的修订号（每次补丁请求带 base_rev）。
    pub rev: u64,
    /// 改动后等一会儿再提交，打字时不会每帧提交。
    dirty_at: Option<Instant>,
    /// 上次触发防抖时的草稿内容：草稿再变就重置计时（以最后一次编辑为准）。
    dirty_for: Option<Config>,
    /// 已尝试应用但失败的草稿：内容不变就不自动重试，避免每帧重试刷屏。
    failed_draft: Option<Config>,
    /// 热键冲突提示：spec → 原因。
    conflicts: HashMap<String, String>,
    /// 已经探测过的 spec（RegisterHotKey 是有副作用的，不能每帧调）。
    probed: Vec<String>,
    /// 这次录制是什么时候开始的：长时间收不到按键要给个提示。
    rec_start: Option<Instant>,
    /// 方案切换预览：变更列表 + 冲突，等待用户确认。
    pub scheme_preview: Option<SwitchPlan>,
    /// 截图工具栏拖拽排序：正在拖动的行下标（对应设置页当前展示顺序）。
    drag_toolbar: Option<usize>,
    /// 剪贴板截图显示信息拖拽排序：正在拖动的行下标。
    drag_info_field: Option<usize>,
    /// 本机已安装的全部 Windows 字体缓存（首次进截图设置时枚举）。
    system_fonts: Option<Vec<String>>,
    /// 本地字体搜索过滤关键词。
    font_filter: String,
    /// 设置页实时剪贴板背景预览图缓存：(路径, 纹理)。
    bg_preview_tex: Option<(String, Option<egui::TextureHandle>)>,
}

impl SettingsState {
    pub fn new(config: &Config, rev: u64) -> Self {
        // 确保保存目录与收藏夹目录在设置页始终显示真实默认路径，绝不留空
        let mut normalized = config.clone();
        if normalized.save_dir.trim().is_empty() {
            normalized.save_dir = config.save_dir().to_string_lossy().into_owned();
        }
        if normalized.collect_dir.trim().is_empty() {
            normalized.collect_dir = config.collect_dir().to_string_lossy().into_owned();
        }
        Self {
            draft: normalized.clone(),
            saved: normalized,
            status: None,
            recording: None,
            tab: Tab::General,
            rev,
            dirty_at: None,
            dirty_for: None,
            failed_draft: None,
            conflicts: HashMap::new(),
            probed: Vec::new(),
            rec_start: None,
            scheme_preview: None,
            drag_toolbar: None,
            drag_info_field: None,
            system_fonts: None,
            font_filter: String::new(),
            bg_preview_tex: None,
        }
    }
}

/// Windows 11 Fluent 双栏设置页：左侧 184px 导航轨道 + 右侧独立分组卡片流。
pub fn show(ui: &mut egui::Ui, state: &mut SettingsState) {
    capture_hotkey(ui, state);
    let p = theme::current(ui);
    ui.spacing_mut().slider_width = 190.0;

    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        // ------------------------------------------------------------ 左导航轨道
        ui.allocate_ui_with_layout(
            egui::vec2(184.0, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                egui::Frame::new()
                    .fill(p.sidebar)
                    .stroke(egui::Stroke::new(1.0, p.line))
                    .corner_radius(12)
                    .inner_margin(egui::Margin::symmetric(8, 10))
                    .show(ui, |ui| {
                        let w = ui.available_width().min(166.0);
                        ui.vertical(|ui| {
                            ui.set_width(w);
                            ui.set_height((height - 24.0).max(200.0));
                            ui.spacing_mut().item_spacing.y = 4.0;
                            let mut active_nav_rect: Option<egui::Rect> = None;
                            for tab in Tab::ALL {
                                let (clicked, rect) = nav_item(ui, &p, tab, state.tab == tab);
                                if state.tab == tab {
                                    active_nav_rect = Some(rect);
                                }
                                if clicked {
                                    state.tab = tab;
                                    state.recording = None;
                                }
                            }
                            // Win11 Fluent 侧栏滑动强调竖条（150ms 平滑过渡，静止零开销）
                            if let Some(target) = active_nav_rect {
                                let dur = if state.draft.panel_animations {
                                    0.15
                                } else {
                                    0.0
                                };
                                let cy = ui.ctx().animate_value_with_time(
                                    egui::Id::NULL.with("clippin_settings_nav_cy"),
                                    target.center().y,
                                    dur,
                                );
                                let pill = egui::Rect::from_center_size(
                                    egui::pos2(target.left() + 4.0, cy),
                                    egui::vec2(3.0, 18.0),
                                );
                                ui.painter().rect_filled(pill, 1.5, p.accent);
                            }
                            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                                let mode = if clippin_core::paths::is_portable() {
                                    "便携模式"
                                } else {
                                    "标准模式"
                                };
                                egui::Frame::new()
                                    .fill(p.card)
                                    .stroke(egui::Stroke::new(1.0, p.line))
                                    .corner_radius(8)
                                    .inner_margin(egui::Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.set_width((w - 22.0).max(100.0));
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "ClipPin v{}",
                                                env!("CARGO_PKG_VERSION")
                                            ))
                                            .small()
                                            .strong()
                                            .color(p.text),
                                        );
                                        ui.label(
                                            egui::RichText::new(mode).small().color(p.weak),
                                        );
                                    });
                            });
                        });
                    });
            },
        );

        ui.add_space(14.0);

        // ------------------------------------------------------------ 右侧卡片流
        ui.vertical(|ui| {
            let content_w = ui.available_width();
            ui.set_width(content_w);
            ui.set_height(height);

            // 顶部页面标题栏（主标题 + 副标题 + 恢复本页默认）
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(icons::bold_text(state.tab.label(), 18.0, p.text));
                    ui.label(
                        egui::RichText::new(state.tab.subtitle())
                            .small()
                            .color(p.weak),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if state.tab.can_reset()
                        && subtle_pill_button(
                            ui,
                            &p,
                            icons::UNDO,
                            "恢复本页默认",
                            "只把这一页的设置恢复出厂值，其它页不动",
                        )
                        .clicked()
                    {
                        reset_tab(state, state.tab);
                        state.status = Some(("本页已恢复默认".to_owned(), true));
                    }
                });
            });
            ui.add_space(10.0);

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let inner_scroll_w = (content_w - 14.0).max(280.0);
                    ui.set_min_width(inner_scroll_w);
                    ui.set_max_width(inner_scroll_w);
                    ui.spacing_mut().item_spacing.y = 12.0;
                    match state.tab {
                        Tab::General => general(ui, state),
                        Tab::Capture => capture(ui, state),
                        Tab::Save => save_page(ui, state),
                        Tab::Clipboard => clipboard_page(ui, state),
                        Tab::Hotkey => hotkey_page(ui, state),
                        Tab::Maintenance => maintenance(ui, state),
                        Tab::About => about(ui),
                    }
                    ui.add_space(10.0);
                });
        });
    });

    live_apply(ui, state);
}

/// 实时生效：改动停手 400ms 后把字段补丁交给 daemon；只有真实回执成功才更新 saved。
fn live_apply(ui: &mut egui::Ui, state: &mut SettingsState) {
    if state.draft == state.saved {
        state.dirty_at = None;
        state.dirty_for = None;
        state.failed_draft = None;
        state.status = None;
        return;
    }

    // 1) 完整校验（三个全局键格式/重复、本地键不含 Win、取值范围），并探测外部占用
    check_conflicts(state);
    let mut invalid = state.draft.validate().err().map(|err| format!("{err:#}"));
    if invalid.is_none() {
        for spec in [
            &state.draft.hotkey,
            &state.draft.capture_hotkey,
            &state.draft.search_hotkey,
        ] {
            if let Some(reason) = state.conflicts.get(spec) {
                invalid = Some(format!("热键 {spec} {reason}"));
                break;
            }
        }
    }
    if let Some(reason) = invalid {
        if state.failed_draft.as_ref() != Some(&state.draft) {
            state.failed_draft = Some(state.draft.clone());
            state.status = Some((format!("未生效：{reason}"), false));
        }
        state.dirty_for = Some(state.draft.clone());
        state.dirty_at = Some(Instant::now() + Duration::from_millis(APPLY_DELAY_MS));
        ui.ctx()
            .request_repaint_after(Duration::from_millis(APPLY_DELAY_MS));
        return;
    }
    if state.failed_draft.as_ref() == Some(&state.draft) {
        return;
    }

    let now = Instant::now();
    if !debounce_due(
        &mut state.dirty_for,
        &mut state.dirty_at,
        &state.draft,
        now,
        Duration::from_millis(APPLY_DELAY_MS),
    ) {
        ui.ctx()
            .request_repaint_after(Duration::from_millis(APPLY_DELAY_MS));
        return;
    }
    state.status = Some(("应用中…".to_owned(), true));
    apply_patch_now(state);
}

/// 防抖：第一次改动开始计时，之后每次草稿变化都重置计时（最后一次编辑为准）。
pub(crate) fn debounce_due(
    dirty_for: &mut Option<Config>,
    dirty_at: &mut Option<Instant>,
    draft: &Config,
    now: Instant,
    delay: Duration,
) -> bool {
    if dirty_for.as_ref() != Some(draft) {
        *dirty_for = Some(draft.clone());
        *dirty_at = Some(now + delay);
        return false;
    }
    match *dirty_at {
        Some(due) => {
            if now >= due {
                *dirty_at = None;
                true
            } else {
                false
            }
        }
        None => {
            *dirty_at = Some(now + delay);
            false
        }
    }
}

#[derive(Debug)]
pub(crate) enum ApplyReply {
    Applied(u64),
    /// 版本过期：daemon 返回了当前快照，需要合并后重试。
    Conflict {
        rev: u64,
        toml: String,
    },
    Failed(String),
}

/// 处理一次补丁回执；返回值表示是否需要带新版本号立刻重试。
pub(crate) fn handle_apply_reply(
    state: &mut SettingsState,
    patch: &str,
    reply: ApplyReply,
) -> bool {
    match reply {
        ApplyReply::Applied(rev) => {
            state.rev = rev;
            state.saved = state.draft.clone();
            state.failed_draft = None;
            state.status = Some(("已生效".to_owned(), true));
            false
        }
        ApplyReply::Conflict { rev, toml } => {
            let merged = clippin_core::config::from_toml(&toml).and_then(|snapshot| {
                let merged = clippin_core::config::merge_patch(&snapshot, patch)?;
                Ok((snapshot, merged))
            });
            match merged {
                Ok((snapshot, merged)) => {
                    state.rev = rev;
                    state.saved = snapshot;
                    state.draft = merged;
                    state.failed_draft = None;
                    state.status = Some(("已合并其他窗口的更改，正在重新应用".to_owned(), true));
                    true
                }
                Err(err) => {
                    state.failed_draft = Some(state.draft.clone());
                    state.status = Some((format!("未生效：{err:#}"), false));
                    false
                }
            }
        }
        ApplyReply::Failed(reason) => {
            state.failed_draft = Some(state.draft.clone());
            state.status = Some((format!("未生效：{reason}"), false));
            false
        }
    }
}

fn request_apply(rev: u64, patch: &str) -> ApplyReply {
    match clippin_core::ipc::call(&clippin_core::ipc::Request::ApplyConfigPatch {
        base_rev: rev,
        patch: patch.to_owned(),
    }) {
        Ok(clippin_core::ipc::Response::ConfigApplied { rev }) => ApplyReply::Applied(rev),
        Ok(clippin_core::ipc::Response::ConfigSnapshot { rev, toml }) => {
            ApplyReply::Conflict { rev, toml }
        }
        Ok(clippin_core::ipc::Response::Err(err)) => ApplyReply::Failed(err),
        Ok(other) => ApplyReply::Failed(format!("未预期响应: {other:?}")),
        Err(err) => ApplyReply::Failed(format!("daemon 未响应: {err}")),
    }
}

/// 计算字段补丁并提交；冲突时用快照合并后重试一次。
fn apply_patch_now(state: &mut SettingsState) {
    for _ in 0..2 {
        let patch = match clippin_core::config::diff_patch(&state.saved, &state.draft) {
            Ok(patch) => patch,
            Err(err) => {
                state.failed_draft = Some(state.draft.clone());
                state.status = Some((format!("未生效：{err:#}"), false));
                return;
            }
        };
        if patch.trim().is_empty() {
            state.saved = state.draft.clone();
            state.status = Some(("已生效".to_owned(), true));
            return;
        }
        let reply = request_apply(state.rev, &patch);
        let retry = handle_apply_reply(state, &patch, reply);
        if !retry {
            return;
        }
    }
    state.failed_draft = Some(state.draft.clone());
    state.status = Some(("未生效：配置版本连续冲突".to_owned(), false));
}

/// 关闭设置窗口前把未提交的合法改动同步提交，避免直接丢掉最后一次编辑。
pub fn flush_before_close(state: &mut SettingsState) {
    if state.draft != state.saved
        && state.failed_draft.as_ref() != Some(&state.draft)
        && state.draft.validate().is_ok()
    {
        state.status = Some(("应用中…".to_owned(), true));
        apply_patch_now(state);
    }
}

/// 全局热键冲突检测：只探测「和已生效的不一样」的那些。
fn check_conflicts(state: &mut SettingsState) {
    let targets = [
        (state.draft.hotkey.clone(), state.saved.hotkey.clone()),
        (
            state.draft.capture_hotkey.clone(),
            state.saved.capture_hotkey.clone(),
        ),
        (
            state.draft.search_hotkey.clone(),
            state.saved.search_hotkey.clone(),
        ),
    ];
    let mut fresh: Vec<(String, Option<String>)> = Vec::new();
    for (spec, in_use) in targets {
        if spec == in_use || state.probed.contains(&spec) {
            continue;
        }
        let verdict = hotkey::probe(&spec).err();
        state.probed.push(spec.clone());
        fresh.push((spec, verdict));
    }
    for (spec, verdict) in fresh {
        match verdict {
            Some(reason) => {
                state.conflicts.insert(spec, reason);
            }
            None => {
                state.conflicts.remove(&spec);
            }
        }
    }
    state.conflicts.retain(|spec, _| {
        !spec.eq_ignore_ascii_case(&state.saved.hotkey)
            && !spec.eq_ignore_ascii_case(&state.saved.capture_hotkey)
            && !spec.eq_ignore_ascii_case(&state.saved.search_hotkey)
    });
}

/// 只回滚某一页的字段，其它页（尤其是保存目录、热键）原样留着。
fn reset_tab(state: &mut SettingsState, tab: Tab) {
    let d = Config::default();
    match tab {
        Tab::General => {
            state.draft.theme = d.theme;
            state.draft.panel_font_size = d.panel_font_size;
            state.draft.panel_animations = d.panel_animations;
            state.draft.theme_accent = d.theme_accent;
            state.draft.panel_bg_color = d.panel_bg_color;
            state.draft.panel_opacity = d.panel_opacity;
            state.draft.panel_bg_image = d.panel_bg_image;
            state.draft.panel_bg_image_opacity = d.panel_bg_image_opacity;
            state.draft.start_with_windows = d.start_with_windows;
        }
        Tab::Capture => {
            state.draft.capture_to_clipboard = d.capture_to_clipboard;
            state.draft.capture_auto_save = d.capture_auto_save;
            state.draft.notify_after_capture = d.notify_after_capture;
            state.draft.copy_path_after_save = d.copy_path_after_save;
            state.draft.include_cursor = d.include_cursor;
            state.draft.allow_multi_capture = d.allow_multi_capture;
            state.draft.shot_colors = d.shot_colors;
            state.draft.shot_fonts = d.shot_fonts;
            state.draft.shot_toolbar_items = d.shot_toolbar_items;
            state.draft.overlay_dim = d.overlay_dim;
            state.draft.image_max_px = d.image_max_px;
        }
        Tab::Save => {
            state.draft.save_dir = d.save_dir;
            state.draft.collect_dir = d.collect_dir;
            state.draft.save_filename = d.save_filename;
            state.draft.image_format = d.image_format;
            state.draft.jpg_quality = d.jpg_quality;
        }
        Tab::Clipboard => {
            state.draft.emoji_max_px = d.emoji_max_px;
            state.draft.emoji_auto_compress = d.emoji_auto_compress;
            state.draft.max_items = d.max_items;
            state.draft.max_days = d.max_days;
            state.draft.max_text_kb = d.max_text_kb;
            state.draft.store_images = d.store_images;
            state.draft.skip_sensitive = d.skip_sensitive;
            state.draft.privacy_strict = d.privacy_strict;
            state.draft.exclude_apps = d.exclude_apps;
            state.draft.panel_view = d.panel_view;
            state.draft.preview_trigger = d.preview_trigger;
            state.draft.image_title_style = d.image_title_style;
            state.draft.image_info_fields = d.image_info_fields;
        }
        Tab::Hotkey => {
            state.draft.hotkey = d.hotkey;
            state.draft.capture_hotkey = d.capture_hotkey;
            state.draft.search_hotkey = d.search_hotkey;
            state.draft.key_paste = d.key_paste;
            state.draft.key_copy = d.key_copy;
            state.draft.key_pin = d.key_pin;
            state.draft.key_delete = d.key_delete;
            state.draft.key_close = d.key_close;
            state.draft.key_shot_confirm = d.key_shot_confirm;
            state.draft.key_shot_copy = d.key_shot_copy;
            state.draft.key_shot_save = d.key_shot_save;
            state.draft.key_shot_pin = d.key_shot_pin;
            state.draft.key_shot_scroll = d.key_shot_scroll;
            state.draft.key_shot_undo = d.key_shot_undo;
            state.draft.key_shot_redo = d.key_shot_redo;
            state.draft.key_shot_back = d.key_shot_back;
            state.draft.key_shot_close = d.key_shot_close;
            state.draft.shot_profile = d.shot_profile.clone();
            state.draft.key_shot_quick_save = d.key_shot_quick_save.clone();
            state.draft.key_shot_ocr = d.key_shot_ocr.clone();
            state.draft.key_shot_screen = d.key_shot_screen.clone();
            state.draft.shot_bindings_prev = d.shot_bindings_prev.clone();
            state.scheme_preview = None;
            state.probed.clear();
        }
        Tab::Maintenance | Tab::About => {}
    }
    state.recording = None;
    state.dirty_at = Some(Instant::now());
}

// ---------------------------------------------------------------- Fluent UI 原语

/// 左侧导航胶囊项（激活竖条由外层平滑滑动动画绘制，返回 `(是否点击, 按钮矩形)`）。
fn nav_item(ui: &mut egui::Ui, p: &theme::Palette, tab: Tab, picked: bool) -> (bool, egui::Rect) {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 36.0), egui::Sense::click());
    let hot = resp.hovered();
    if picked {
        ui.painter().rect_filled(rect, 8.0, p.sel);
    } else if hot {
        ui.painter().rect_filled(rect, 8.0, p.hover);
    }
    let icon_color = if picked || hot { p.accent } else { p.weak };
    let text_color = if picked { p.accent } else { p.text };
    let font_size = icons::current_size(ui);
    ui.painter().text(
        egui::pos2(rect.left() + 20.0, rect.center().y),
        egui::Align2::CENTER_CENTER,
        tab.icon().to_string(),
        icons::font(font_size + 2.0),
        icon_color,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 36.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        tab.label(),
        if picked {
            icons::bold_font(font_size)
        } else {
            egui::FontId::proportional(font_size)
        },
        text_color,
    );
    (resp.clicked(), rect)
}

/// 轻描边圆角按钮（用于标题栏「恢复本页默认」等辅助操作）。
fn subtle_pill_button(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    icon: char,
    label: &str,
    tip: &str,
) -> egui::Response {
    let size = (icons::current_size(ui) - 1.0).max(12.0);
    let btn = egui::Button::new(icons::colored_job(icon, label, size, p.text))
        .fill(p.card)
        .stroke(egui::Stroke::new(1.0, p.line))
        .corner_radius(8.0)
        .min_size(egui::vec2(0.0, 30.0));
    ui.add(btn).on_hover_text(tip)
}

/// Windows 11 Fluent 开关胶囊（38×20 DIP，带 130ms 平滑滑块过渡动效）。
fn fluent_toggle(ui: &mut egui::Ui, value: &mut bool) -> egui::Response {
    let p = theme::current(ui);
    let desired = egui::vec2(38.0, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    if resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }
    let hot = resp.hovered();
    let t = ui.ctx().animate_bool_with_time(resp.id, *value, 0.13);
    let radius = rect.height() * 0.5;
    let painter = ui.painter();

    let off_fill = if hot { p.hover } else { p.bg };
    let on_fill = if hot {
        p.accent.gamma_multiply(0.92)
    } else {
        p.accent
    };
    let lerp_c = |a: egui::Color32, b: egui::Color32, k: f32| {
        let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * k).round() as u8;
        egui::Color32::from_rgb(ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()))
    };
    painter.rect_filled(rect, radius, lerp_c(off_fill, on_fill, t));
    if t < 0.98 {
        let border = if hot { p.text } else { p.weak }.gamma_multiply(1.0 - t);
        painter.rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1.2, border),
            egui::StrokeKind::Inside,
        );
    }
    let x_off = rect.left() + radius;
    let x_on = rect.right() - radius;
    let knob = egui::pos2(x_off + (x_on - x_off) * t, rect.center().y);
    let knob_r = if hot { 6.5 } else { 5.8 };
    let knob_col = lerp_c(if hot { p.text } else { p.weak }, egui::Color32::WHITE, t);
    painter.circle_filled(knob, knob_r, knob_col);
    resp
}

/// Fluent 分组卡片：外部小标题 + 独立圆角白卡/深卡（严格锁定卡片宽度，绝不向右溢出）。
fn card_group(ui: &mut egui::Ui, icon: char, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    let p = theme::current(ui);
    let size = icons::current_size(ui);
    let outer_w = ui.available_width().max(260.0);
    let inner_w = (outer_w - 30.0).max(220.0);
    ui.vertical(|ui| {
        ui.set_min_width(outer_w);
        ui.set_max_width(outer_w);
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.horizontal(|ui| {
            ui.add_space(2.0);
            ui.label(icons::glyph(icon, size + 1.0).color(p.accent));
            ui.label(icons::bold_text(title, size, p.text));
        });
        egui::Frame::new()
            .fill(p.card)
            .stroke(egui::Stroke::new(1.0, p.line))
            .corner_radius(10)
            .inner_margin(egui::Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_min_width(inner_w);
                ui.set_max_width(inner_w);
                ui.spacing_mut().item_spacing.y = 8.0;
                add(ui);
            });
    });
}

/// 卡片内行间细分割线。
fn row_divider(ui: &mut egui::Ui) {
    let p = theme::current(ui);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, p.line);
}

/// 开关型设置行：左侧标题+自动换行说明，右侧固定宽 Fluent Toggle，严格右对齐。
fn toggle_row(ui: &mut egui::Ui, title: &str, desc: &str, value: &mut bool) -> egui::Response {
    let p = theme::current(ui);
    let row_w = ui.available_width().max(220.0);
    let right_w = 46.0;
    let left_w = (row_w - right_w - 12.0).max(120.0);
    let mut toggle_resp = None;
    ui.horizontal(|ui| {
        ui.set_min_width(row_w);
        ui.set_max_width(row_w);
        ui.allocate_ui_with_layout(
            egui::vec2(left_w, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_max_width(left_w);
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add(egui::Label::new(egui::RichText::new(title).color(p.text)).wrap());
                if !desc.is_empty() {
                    ui.add(egui::Label::new(egui::RichText::new(desc).small().color(p.weak)).wrap());
                }
            },
        );
        ui.allocate_ui_with_layout(
            egui::vec2(right_w, 0.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                toggle_resp = Some(fluent_toggle(ui, value));
            },
        );
    });
    toggle_resp.expect("toggle_row always renders fluent_toggle")
}

/// 控件型设置行：严格双栏定宽分配（左侧自动换行、右侧精准靠右对齐，绝不撑破或越界）。
fn control_row_w(
    ui: &mut egui::Ui,
    title: &str,
    desc: &str,
    right_w: f32,
    add: impl FnOnce(&mut egui::Ui),
) {
    let p = theme::current(ui);
    let row_w = ui.available_width().max(220.0);
    let rw = right_w.min((row_w * 0.62).max(120.0));
    let left_w = (row_w - rw - 14.0).max(110.0);
    ui.horizontal(|ui| {
        ui.set_min_width(row_w);
        ui.set_max_width(row_w);
        ui.allocate_ui_with_layout(
            egui::vec2(left_w, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_max_width(left_w);
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add(egui::Label::new(egui::RichText::new(title).color(p.text)).wrap());
                if !desc.is_empty() {
                    ui.add(egui::Label::new(egui::RichText::new(desc).small().color(p.weak)).wrap());
                }
            },
        );
        ui.allocate_ui_with_layout(
            egui::vec2(rw, 0.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                add(ui);
            },
        );
    });
}

/// 默认控件型设置行（适配 154px 统一 NumberBox 及标准紧凑控件）。
fn control_row(ui: &mut egui::Ui, title: &str, desc: &str, add: impl FnOnce(&mut egui::Ui)) {
    control_row_w(ui, title, desc, 160.0, add);
}

/// 分段胶囊选择器（主题 / 格式等互斥选项）。
fn segmented_pills(
    ui: &mut egui::Ui,
    p: &theme::Palette,
    current: &mut String,
    options: &[(&str, &str, Option<char>)],
) {
    let size = (icons::current_size(ui) - 1.0).max(12.0);
    egui::Frame::new()
        .fill(p.bg)
        .stroke(egui::Stroke::new(1.0, p.line))
        .corner_radius(8)
        .inner_margin(egui::Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                for &(label, value, icon) in options {
                    let picked = current.eq_ignore_ascii_case(value);
                    let fg = if picked { p.accent } else { p.weak };
                    let btn = match icon {
                        Some(ch) => egui::Button::new(icons::colored_job(ch, label, size, fg)),
                        None => egui::Button::new(
                            egui::RichText::new(label).size(size).color(fg),
                        ),
                    }
                    .fill(if picked {
                        p.sel
                    } else {
                        egui::Color32::TRANSPARENT
                    })
                    .stroke(if picked {
                        egui::Stroke::new(1.0, p.accent.gamma_multiply(0.45))
                    } else {
                        egui::Stroke::NONE
                    })
                    .corner_radius(6.0)
                    .min_size(egui::vec2(0.0, 26.0));
                    if ui.add(btn).clicked() {
                        *current = value.to_owned();
                    }
                }
            });
        });
}

/// Fluent NumberBox 统一固定宽度（148px）数值修改框（`−` `[ 可直接输入 ]` `+`），
/// 每一行右对齐严丝合缝，绝不拉宽撑破父容器。
const NUMBER_BOX_INNER_W: f32 = 142.0;
const NUMBER_BOX_FIELD_W: f32 = 86.0;

fn stepper_frame(ui: &mut egui::Ui, p: &theme::Palette, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(p.bg)
        .stroke(egui::Stroke::new(1.0, p.line))
        .corner_radius(7)
        .inner_margin(egui::Margin::same(2))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(NUMBER_BOX_INNER_W, 24.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(NUMBER_BOX_INNER_W);
                    ui.set_max_width(NUMBER_BOX_INNER_W);
                    ui.spacing_mut().item_spacing.x = 2.0;
                    add(ui);
                },
            );
        });
}

fn stepper_btn(ui: &mut egui::Ui, p: &theme::Palette, symbol: &str) -> bool {
    ui.add(
        egui::Button::new(egui::RichText::new(symbol).size(13.0).color(p.text))
            .fill(p.card)
            .stroke(egui::Stroke::NONE)
            .corner_radius(5.0)
            .min_size(egui::vec2(26.0, 24.0)),
    )
    .clicked()
}

fn number_box_f32(
    ui: &mut egui::Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    decimals: usize,
    step: f32,
    suffix: &str,
) {
    let p = theme::current(ui);
    stepper_frame(ui, &p, |ui| {
        if stepper_btn(ui, &p, "−") {
            *value = (*value - step).clamp(*range.start(), *range.end());
        }
        ui.add_sized(
            [NUMBER_BOX_FIELD_W, 24.0],
            egui::DragValue::new(value)
                .range(range.clone())
                .speed(step * 0.5)
                .fixed_decimals(decimals)
                .update_while_editing(false)
                .suffix(suffix),
        )
        .on_hover_text("单击直接输入数值，回车确认；或点两侧 − / + 步进");
        if stepper_btn(ui, &p, "+") {
            *value = (*value + step).clamp(*range.start(), *range.end());
        }
    });
}

fn number_box_u32(
    ui: &mut egui::Ui,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    step: u32,
    suffix: &str,
) {
    let p = theme::current(ui);
    stepper_frame(ui, &p, |ui| {
        if stepper_btn(ui, &p, "−") {
            *value = value.saturating_sub(step).clamp(*range.start(), *range.end());
        }
        ui.add_sized(
            [NUMBER_BOX_FIELD_W, 24.0],
            egui::DragValue::new(value)
                .range(range.clone())
                .speed(step.max(1) as f64 * 0.25)
                .update_while_editing(false)
                .suffix(suffix),
        )
        .on_hover_text("单击直接输入数值，回车确认；或点两侧 − / + 步进");
        if stepper_btn(ui, &p, "+") {
            *value = value.saturating_add(step).clamp(*range.start(), *range.end());
        }
    });
}

fn number_box_u8(
    ui: &mut egui::Ui,
    value: &mut u8,
    range: std::ops::RangeInclusive<u8>,
    step: u8,
    suffix: &str,
) {
    let p = theme::current(ui);
    stepper_frame(ui, &p, |ui| {
        if stepper_btn(ui, &p, "−") {
            *value = value.saturating_sub(step).clamp(*range.start(), *range.end());
        }
        ui.add_sized(
            [NUMBER_BOX_FIELD_W, 24.0],
            egui::DragValue::new(value)
                .range(range.clone())
                .speed(1.0)
                .update_while_editing(false)
                .suffix(suffix),
        )
        .on_hover_text("单击直接输入数值，回车确认；或点两侧 − / + 步进");
        if stepper_btn(ui, &p, "+") {
            *value = value.saturating_add(step).clamp(*range.start(), *range.end());
        }
    });
}

fn number_box_usize(
    ui: &mut egui::Ui,
    value: &mut usize,
    range: std::ops::RangeInclusive<usize>,
    step: usize,
    suffix: &str,
) {
    let p = theme::current(ui);
    stepper_frame(ui, &p, |ui| {
        if stepper_btn(ui, &p, "−") {
            *value = value.saturating_sub(step).clamp(*range.start(), *range.end());
        }
        ui.add_sized(
            [NUMBER_BOX_FIELD_W, 24.0],
            egui::DragValue::new(value)
                .range(range.clone())
                .speed(step.max(1) as f64 * 0.25)
                .update_while_editing(false)
                .suffix(suffix),
        )
        .on_hover_text("单击直接输入数值，回车确认；或点两侧 − / + 步进");
        if stepper_btn(ui, &p, "+") {
            *value = value.saturating_add(step).clamp(*range.start(), *range.end());
        }
    });
}

fn number_box_i64(
    ui: &mut egui::Ui,
    value: &mut i64,
    range: std::ops::RangeInclusive<i64>,
    step: i64,
    suffix: &str,
) {
    let p = theme::current(ui);
    stepper_frame(ui, &p, |ui| {
        if stepper_btn(ui, &p, "−") {
            *value = value.saturating_sub(step).clamp(*range.start(), *range.end());
        }
        ui.add_sized(
            [NUMBER_BOX_FIELD_W, 24.0],
            egui::DragValue::new(value)
                .range(range.clone())
                .speed(1.0)
                .update_while_editing(false)
                .suffix(suffix),
        )
        .on_hover_text("单击直接输入数值，回车确认；或点两侧 − / + 步进");
        if stepper_btn(ui, &p, "+") {
            *value = value.saturating_add(step).clamp(*range.start(), *range.end());
        }
    });
}

fn hint(ui: &mut egui::Ui, text: &str) {
    let p = theme::current(ui);
    ui.label(egui::RichText::new(text).small().color(p.weak));
}

// ---------------------------------------------------------------- 通用

fn general(ui: &mut egui::Ui, state: &mut SettingsState) {
    let p = theme::current(ui);
    card_group(ui, icons::PALETTE, "外观与显示", |ui| {
        control_row_w(
            ui,
            "主题模式",
            "浅色贴近 Win11 开始菜单观感，深色自动压暗所有窗口",
            246.0,
            |ui| {
                segmented_pills(
                    ui,
                    &p,
                    &mut state.draft.theme,
                    &[
                        ("跟随系统", "system", Some(icons::HALF)),
                        ("浅色", "light", Some(icons::SUN)),
                        ("深色", "dark", Some(icons::MOON)),
                    ],
                );
            },
        );
        row_divider(ui);
        control_row(
            ui,
            "面板字号",
            "单击数值框直接输入，或点 − / + 调整（11~20 px）",
            |ui| {
                number_box_f32(ui, &mut state.draft.panel_font_size, 11.0..=20.0, 0, 1.0, " px");
            },
        );
        row_divider(ui);
        toggle_row(
            ui,
            "启用剪贴板弹出与切换动画",
            "弹出渐入上浮、分类滑块、行选中高亮与搜索框展开带 150ms 平滑过渡；静止零 CPU 占用",
            &mut state.draft.panel_animations,
        );
    });

    card_group(ui, icons::IMAGE, "主题色与剪贴板背景", |ui| {
        // 1. 主题强调色
        control_row_w(
            ui,
            "主题强调色",
            "影响按钮、激活分类、选中指示条与开关的高亮主色",
            274.0,
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if subtle_pill_button(ui, &p, icons::UNDO, "默认", "恢复默认主题蓝")
                        .clicked()
                    {
                        state.draft.theme_accent.clear();
                    }
                    let mut rgb = clippin_core::config::parse_hex_rgb(&state.draft.theme_accent)
                        .unwrap_or([p.accent.r(), p.accent.g(), p.accent.b()]);
                    if egui::color_picker::color_edit_button_srgb(ui, &mut rgb).changed() {
                        state.draft.theme_accent = clippin_core::config::format_hex_rgb(rgb);
                    }
                    const ACCENT_PRESETS: [(&str, [u8; 3]); 6] = [
                        ("经典蓝", [0x15, 0x5B, 0xD7]),
                        ("青碧", [0x08, 0x91, 0xB2]),
                        ("翡翠绿", [0x10, 0xB9, 0x81]),
                        ("琥珀橙", [0xEA, 0x58, 0x0C]),
                        ("玫瑰红", [0xE1, 0x1D, 0x48]),
                        ("靛紫", [0x7C, 0x3A, 0xED]),
                    ];
                    for (name, c) in ACCENT_PRESETS.iter().rev() {
                        let hex = clippin_core::config::format_hex_rgb(*c);
                        let picked = state.draft.theme_accent.eq_ignore_ascii_case(&hex);
                        let (r, resp) =
                            ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
                        ui.painter().circle_filled(
                            r.center(),
                            8.5,
                            egui::Color32::from_rgb(c[0], c[1], c[2]),
                        );
                        if picked {
                            ui.painter().circle_stroke(
                                r.center(),
                                10.0,
                                egui::Stroke::new(2.0, p.text),
                            );
                        }
                        if resp.on_hover_text(*name).clicked() {
                            state.draft.theme_accent = hex;
                        }
                    }
                });
            },
        );

        row_divider(ui);

        // 2. 剪贴板窗口整体不透明度（只作用于剪贴板面板，并在下方实时预览）
        control_row(
            ui,
            "剪贴板背景不透明度",
            "仅作用于剪贴板弹出窗口（55%~100%，设置页保持清晰不透明）",
            |ui| {
                number_box_u8(ui, &mut state.draft.panel_opacity, 55..=100, 5, " %");
            },
        );

        row_divider(ui);

        // 3. 剪贴板自定义纯色背景
        control_row_w(
            ui,
            "剪贴板纯色背景",
            "自定义面板底色，系统会自动适配文字明暗保证清晰对比度",
            274.0,
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if subtle_pill_button(ui, &p, icons::UNDO, "跟随主题", "恢复浅色/深色默认底色")
                        .clicked()
                    {
                        state.draft.panel_bg_color.clear();
                    }
                    let mut bg_rgb =
                        clippin_core::config::parse_hex_rgb(&state.draft.panel_bg_color)
                            .unwrap_or([p.card.r(), p.card.g(), p.card.b()]);
                    if egui::color_picker::color_edit_button_srgb(ui, &mut bg_rgb).changed() {
                        state.draft.panel_bg_color = clippin_core::config::format_hex_rgb(bg_rgb);
                    }
                    const BG_PRESETS: [(&str, [u8; 3]); 5] = [
                        ("纯白", [0xFF, 0xFF, 0xFF]),
                        ("冰雾灰", [0xF2, 0xF5, 0xFA]),
                        ("暖羊皮", [0xFA, 0xF6, 0xEE]),
                        ("夜海蓝", [0x14, 0x1C, 0x2B]),
                        ("石墨黑", [0x18, 0x1A, 0x1F]),
                    ];
                    for (name, c) in BG_PRESETS.iter().rev() {
                        let hex = clippin_core::config::format_hex_rgb(*c);
                        let picked = state.draft.panel_bg_color.eq_ignore_ascii_case(&hex);
                        let (r, resp) =
                            ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
                        ui.painter().circle_filled(
                            r.center(),
                            8.5,
                            egui::Color32::from_rgb(c[0], c[1], c[2]),
                        );
                        ui.painter().circle_stroke(
                            r.center(),
                            8.5,
                            egui::Stroke::new(1.0, p.line),
                        );
                        if picked {
                            ui.painter().circle_stroke(
                                r.center(),
                                10.0,
                                egui::Stroke::new(2.0, p.accent),
                            );
                        }
                        if resp.on_hover_text(*name).clicked() {
                            state.draft.panel_bg_color = hex;
                        }
                    }
                });
            },
        );

        row_divider(ui);

        // 4. 剪贴板自定义图片背景
        ui.label(egui::RichText::new("剪贴板自定义图片背景").color(p.text));
        ui.horizontal(|ui| {
            ui.add_sized(
                [(ui.available_width() - 176.0).max(120.0), 28.0],
                egui::TextEdit::singleline(&mut state.draft.panel_bg_image)
                    .hint_text("未设置（点击右侧选择本地 PNG / JPG / BMP 图片）"),
            );
            if subtle_pill_button(ui, &p, icons::IMAGE, "选择图片…", "选取本地图片作为剪贴板壁纸")
                .clicked()
            {
                if let Some(path) = pick_bg_image_file() {
                    state.draft.panel_bg_image = path.to_string_lossy().into_owned();
                }
            }
            if subtle_pill_button(ui, &p, icons::X_LG, "清除", "移除自定义图片背景")
                .clicked()
            {
                state.draft.panel_bg_image.clear();
            }
        });
        if !state.draft.panel_bg_image.trim().is_empty() {
            control_row(
                ui,
                "背景图显现度",
                "自动叠加半透明磨砂遮罩保护文字清晰度（5%~85%，推荐 25%~40%）",
                |ui| {
                    number_box_u8(
                        ui,
                        &mut state.draft.panel_bg_image_opacity,
                        5..=85,
                        5,
                        " %",
                    );
                },
            );
        }

        row_divider(ui);
        // 5. 剪贴板实时外观预览（实时呈现主题色、背景色、背景图显现度与窗口不透明度）
        render_clipboard_preview(ui, state);
    });

    card_group(ui, icons::POWER, "系统启动", |ui| {
        toggle_row(
            ui,
            "开机自动启动",
            "写入 HKCU\\...\\Run，仅静默拉起后台常驻服务，面板按热键再出现",
            &mut state.draft.start_with_windows,
        );
        if autostart::is_enabled() != state.draft.start_with_windows {
            ui.label(
                egui::RichText::new("注册表当前状态与此不一致，停手后将自动同步")
                    .small()
                    .color(p.accent),
            );
        }
    });

    card_group(ui, icons::TRANSLATE, "界面语言", |ui| {
        control_row(ui, "显示语言", "当前内置简体中文，多语言包规划中", |ui| {
            let mut lang = "zh".to_owned();
            segmented_pills(ui, &p, &mut lang, &[("简体中文", "zh", None)]);
        });
    });
}

// ---------------------------------------------------------------- 截图

fn capture(ui: &mut egui::Ui, state: &mut SettingsState) {
    let p = theme::current(ui);
    card_group(ui, icons::CROP, "截图行为", |ui| {
        toggle_row(
            ui,
            "截完自动复制到剪贴板",
            "按下确认或复制按钮时，将合成图像写入系统剪贴板",
            &mut state.draft.capture_to_clipboard,
        );
        row_divider(ui);
        toggle_row(
            ui,
            "截完自动存成文件",
            "自动按「保存」页的目录与命名模板落盘（关闭时工具栏仍可手动保存）",
            &mut state.draft.capture_auto_save,
        );
        row_divider(ui);
        toggle_row(
            ui,
            "保存后弹出桌面通知",
            "点击通知可直接定位并打开已保存的截图文件",
            &mut state.draft.notify_after_capture,
        );
        row_divider(ui);
        toggle_row(
            ui,
            "保存后将文件路径写入剪贴板",
            "便于在终端或文档里直接粘贴本地图片路径",
            &mut state.draft.copy_path_after_save,
        );
        row_divider(ui);
        toggle_row(
            ui,
            "截图时包含鼠标指针",
            "制作操作教程或问题反馈时连同当前光标一起捕获",
            &mut state.draft.include_cursor,
        );
        row_divider(ui);
        toggle_row(
            ui,
            "允许同时开启多个截图窗口（重叠截图）",
            "默认关闭：只允许一个截图层，防止误按热键重叠；开启后支持多次连续重叠截图",
            &mut state.draft.allow_multi_capture,
        );
    });

    card_group(ui, icons::PALETTE, "标注常驻快捷色板（5 色）", |ui| {
        hint(
            ui,
            "自定义截图二级工具栏中常驻显示的 5 枚快捷色块；更多颜色可在截图时点调色板图标展开 18 色盘。",
        );
        let mut pal = state.draft.shot_palette();
        let mut pal_changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            for (i, rgb) in pal.iter_mut().enumerate() {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    if egui::color_picker::color_edit_button_srgb(ui, rgb).changed() {
                        pal_changed = true;
                    }
                    ui.label(
                        egui::RichText::new(format!(
                            "色{} {}",
                            i + 1,
                            clippin_core::config::format_hex_rgb(*rgb)
                        ))
                        .size(10.5)
                        .color(p.weak),
                    );
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if subtle_pill_button(
                    ui,
                    &p,
                    icons::UNDO,
                    "恢复默认色板",
                    "还原出厂的红 / 橙 / 绿 / 蓝 / 灰 5 色",
                )
                .clicked()
                {
                    pal = clippin_core::config::DEFAULT_SHOT_PALETTE;
                    pal_changed = true;
                }
            });
        });
        if pal_changed {
            state.draft.set_shot_palette(&pal);
        }
    });

    card_group(ui, icons::TYPE, "文字标注常用字体（读取本机已安装字体）", |ui| {
        hint(
            ui,
            "勾选或搜索本机已安装的字体加入常用列表，截图文字工具的下拉框将按此顺序显示。",
        );
        let mut selected = state.draft.shot_font_list();
        let mut changed = false;

        // 已选常用字体胶囊（支持排序与移除）
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            let mut remove_idx: Option<usize> = None;
            let mut move_left: Option<usize> = None;
            for (i, face) in selected.iter().enumerate() {
                egui::Frame::new()
                    .fill(p.sel)
                    .stroke(egui::Stroke::new(1.0, p.accent.gamma_multiply(0.45)))
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let label = clippin_core::fonts::short_font_label(face);
                            ui.label(egui::RichText::new(label).size(12.0).color(p.accent));
                            if i > 0
                                && ui
                                    .add(egui::Button::new("‹").frame(false))
                                    .on_hover_text("前移")
                                    .clicked()
                            {
                                move_left = Some(i);
                            }
                            if selected.len() > 1
                                && ui
                                    .add(egui::Button::new("×").frame(false))
                                    .on_hover_text("从常用字体中移除")
                                    .clicked()
                            {
                                remove_idx = Some(i);
                            }
                        });
                    });
            }
            if let Some(i) = move_left {
                selected.swap(i - 1, i);
                changed = true;
            }
            if let Some(i) = remove_idx {
                selected.remove(i);
                changed = true;
            }
        });

        row_divider(ui);

        // 搜索并从本机所有字体中勾选
        let all_fonts = state
            .system_fonts
            .get_or_insert_with(clippin_core::fonts::list_system_fonts);
        ui.horizontal(|ui| {
            ui.add_sized(
                [240.0, 26.0],
                egui::TextEdit::singleline(&mut state.font_filter)
                    .hint_text(format!("搜索本机 {} 种已安装字体…", all_fonts.len())),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if subtle_pill_button(
                    ui,
                    &p,
                    icons::UNDO,
                    "恢复默认字体",
                    "还原默认 5 种常用字体",
                )
                .clicked()
                {
                    state.draft.shot_fonts = clippin_core::config::DEFAULT_SHOT_FONTS.to_owned();
                    selected = state.draft.shot_font_list();
                    changed = false;
                }
            });
        });

        let kw = state.font_filter.trim().to_ascii_lowercase();
        let filtered: Vec<&String> = all_fonts
            .iter()
            .filter(|f| {
                if kw.is_empty() {
                    true
                } else {
                    let short = clippin_core::fonts::short_font_label(f).to_ascii_lowercase();
                    f.to_ascii_lowercase().contains(&kw) || short.contains(&kw)
                }
            })
            .collect();

        egui::Frame::new()
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.0, p.line))
            .corner_radius(8)
            .inner_margin(egui::Margin::same(6))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("settings-system-fonts")
                    .max_height(150.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for face in filtered.iter().take(180) {
                            let is_picked = selected
                                .iter()
                                .any(|s| s.eq_ignore_ascii_case(face.as_str()));
                            let mut checked = is_picked;
                            let short = clippin_core::fonts::short_font_label(face);
                            let display = if short != **face {
                                format!("{short}  ({face})")
                            } else {
                                (*face).clone()
                            };
                            if ui.checkbox(&mut checked, display).changed() {
                                if checked && !is_picked {
                                    if selected.len() < 14 {
                                        selected.push((*face).clone());
                                        changed = true;
                                    }
                                } else if !checked && is_picked && selected.len() > 1 {
                                    selected.retain(|s| !s.eq_ignore_ascii_case(face.as_str()));
                                    changed = true;
                                }
                            }
                        }
                    });
            });

        if changed {
            state.draft.set_shot_font_list(&selected);
        }
    });

    card_group(ui, icons::HALF, "遮罩与画质", |ui| {
        control_row(
            ui,
            "选区外遮罩浓度",
            "0 = 不压暗，0.85 = 强烈聚焦（单击输入或点 − / + 调整）",
            |ui| {
                number_box_f32(ui, &mut state.draft.overlay_dim, 0.0..=0.85, 2, 0.05, "");
            },
        );
        row_divider(ui);
        control_row(
            ui,
            "历史图片最长边上限",
            "超出会降采样入库以节省内存；设为 0 表示保留原图分辨率",
            |ui| {
                number_box_u32(ui, &mut state.draft.image_max_px, 0..=8192, 256, " px");
            },
        );
    });

    card_group(ui, icons::TOOLS, "工具栏功能顺序（支持拖拽排序）", |ui| {
        hint(
            ui,
            "按住左侧拖拽握把上下拖动即可调整截图工具栏顺序，右侧开关控制显示/隐藏（仍保留 ↑↓ 微调）。",
        );
        let enabled = state.draft.toolbar_items();
        let mut order = enabled.clone();
        for key in clippin_core::config::TOOLBAR_ITEM_KEYS {
            if !order.iter().any(|k| k == key) {
                order.push(key.to_string());
            }
        }
        let mut changed: Option<Vec<String>> = None;
        let pointer_y = ui.ctx().input(|i| i.pointer.interact_pos().map(|pos| pos.y));
        let pointer_down = ui.ctx().input(|i| i.pointer.primary_down());
        let mut row_rects: Vec<egui::Rect> = Vec::with_capacity(order.len());
        let mut target_slot: Option<usize> = None;

        for (idx_row, key) in order.iter().enumerate() {
            if idx_row > 0 {
                row_divider(ui);
            }
            let on = enabled.iter().any(|k| k == key);
            let mut flag = on;
            let label = clippin_core::config::toolbar_item_label(key);
            let is_dragging = state.drag_toolbar == Some(idx_row);

            let row_frame = egui::Frame::new()
                .fill(if is_dragging {
                    p.sel
                } else {
                    egui::Color32::TRANSPARENT
                })
                .stroke(if is_dragging {
                    egui::Stroke::new(1.0, p.accent)
                } else {
                    egui::Stroke::NONE
                })
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(6, 4));
            let inner = row_frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    // 左侧拖拽握把 + 标签均可按住拖动
                    let (grip_rect, grip_resp) =
                        ui.allocate_exact_size(egui::vec2(22.0, 24.0), egui::Sense::drag());
                    ui.painter().text(
                        grip_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        clippin_ui_kit::IconId::Grip.code().to_string(),
                        icons::font(16.0),
                        if is_dragging || grip_resp.hovered() {
                            p.accent
                        } else {
                            p.weak
                        },
                    );
                    let label_resp = ui.add(
                        egui::Label::new(egui::RichText::new(label).color(if on {
                            p.text
                        } else {
                            p.weak
                        }))
                        .sense(egui::Sense::drag()),
                    );
                    if grip_resp.hovered() || label_resp.hovered() {
                        ui.ctx().set_cursor_icon(if is_dragging {
                            egui::CursorIcon::Grabbing
                        } else {
                            egui::CursorIcon::Grab
                        });
                    }
                    if grip_resp.drag_started() || label_resp.drag_started() {
                        state.drag_toolbar = Some(idx_row);
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if fluent_toggle(ui, &mut flag).changed() {
                            let mut next_enabled = enabled.clone();
                            if flag {
                                if !next_enabled.iter().any(|k| k == key) {
                                    let default_pos = clippin_core::config::TOOLBAR_ITEM_KEYS
                                        .iter()
                                        .position(|k| k == key)
                                        .unwrap_or(0);
                                    let insert_at = next_enabled
                                        .iter()
                                        .position(|k| {
                                            clippin_core::config::TOOLBAR_ITEM_KEYS
                                                .iter()
                                                .position(|d| d == k)
                                                .unwrap_or(usize::MAX)
                                                > default_pos
                                        })
                                        .unwrap_or(next_enabled.len());
                                    next_enabled.insert(insert_at, key.clone());
                                }
                            } else {
                                next_enabled.retain(|k| k != key);
                            }
                            changed = Some(next_enabled);
                        }
                        let enabled_idx = enabled.iter().position(|k| k == key);
                        if ui
                            .add_enabled(
                                enabled_idx.is_some_and(|idx| idx + 1 < enabled.len()),
                                egui::Button::new("↓").frame(false),
                            )
                            .clicked()
                        {
                            if let Some(idx) = enabled_idx {
                                let mut r = enabled.clone();
                                r.swap(idx, idx + 1);
                                changed = Some(r);
                            }
                        }
                        if ui
                            .add_enabled(
                                enabled_idx.is_some_and(|idx| idx > 0),
                                egui::Button::new("↑").frame(false),
                            )
                            .clicked()
                        {
                            if let Some(idx) = enabled_idx {
                                let mut r = enabled.clone();
                                r.swap(idx - 1, idx);
                                changed = Some(r);
                            }
                        }
                    });
                });
            });
            row_rects.push(inner.response.rect);
        }

        if let Some(from_idx) = state.drag_toolbar {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(py) = pointer_y {
                let mut slot = row_rects.len();
                for (i, r) in row_rects.iter().enumerate() {
                    if py < r.center().y {
                        slot = i;
                        break;
                    }
                }
                target_slot = Some(slot);
                // 画一条清晰的强调蓝插入指示线
                if !row_rects.is_empty() {
                    let y_line = if slot < row_rects.len() {
                        row_rects[slot].top() - 1.0
                    } else {
                        row_rects[row_rects.len() - 1].bottom() + 1.0
                    };
                    let x0 = row_rects[0].left();
                    let x1 = row_rects[0].right();
                    ui.painter().line_segment(
                        [egui::pos2(x0, y_line), egui::pos2(x1, y_line)],
                        egui::Stroke::new(2.5, p.accent),
                    );
                    ui.painter()
                        .circle_filled(egui::pos2(x0 + 3.0, y_line), 3.5, p.accent);
                }
            }
            if !pointer_down {
                if let Some(slot) = target_slot {
                    if from_idx < order.len() {
                        let moved = order.remove(from_idx);
                        let insert_at = if slot > from_idx {
                            (slot - 1).min(order.len())
                        } else {
                            slot.min(order.len())
                        };
                        order.insert(insert_at, moved);
                        // 按新顺序保留已启用的项
                        let next_enabled: Vec<String> = order
                            .iter()
                            .filter(|k| enabled.iter().any(|e| e == *k))
                            .cloned()
                            .collect();
                        if next_enabled != enabled {
                            changed = Some(next_enabled);
                        }
                    }
                }
                state.drag_toolbar = None;
            }
        }

        if let Some(order) = changed {
            state.draft.shot_toolbar_items = order.join(",");
        }
    });
}

// ---------------------------------------------------------------- 保存

fn save_page(ui: &mut egui::Ui, state: &mut SettingsState) {
    let p = theme::current(ui);
    card_group(ui, icons::FOLDER_OPEN, "目录位置", |ui| {
        ui.label(egui::RichText::new("默认截图保存目录").color(p.text));
        ui.horizontal(|ui| {
            ui.add_sized(
                [(ui.available_width() - 168.0).max(120.0), 28.0],
                egui::TextEdit::singleline(&mut state.draft.save_dir),
            );
            if subtle_pill_button(ui, &p, icons::FOLDER_OPEN, "选择…", "调系统对话框选目录")
                .clicked()
            {
                let owner = shell::foreground_window();
                if let Some(dir) = shell::pick_folder(owner, "选择截图保存目录") {
                    state.draft.save_dir = dir.to_string_lossy().into_owned();
                }
            }
            if subtle_pill_button(ui, &p, icons::FOLDER, "打开", "在资源管理器里打开目录")
                .clicked()
            {
                let dir = state.draft.save_dir();
                let _ = std::fs::create_dir_all(&dir);
                let _ = shell::open_path(&dir);
            }
        });
        hint(
            ui,
            &format!("支持自定义任意文件夹；当前落盘路径：{}", state.draft.save_dir().display()),
        );

        row_divider(ui);

        ui.label(egui::RichText::new("收藏夹文件夹").color(p.text));
        ui.horizontal(|ui| {
            ui.add_sized(
                [(ui.available_width() - 168.0).max(120.0), 28.0],
                egui::TextEdit::singleline(&mut state.draft.collect_dir),
            );
            if subtle_pill_button(
                ui,
                &p,
                icons::FOLDER_OPEN,
                "选择…",
                "截图工具栏「更多 → 存到收藏夹」落在这里",
            )
            .clicked()
            {
                let owner = shell::foreground_window();
                if let Some(dir) = shell::pick_folder(owner, "选择收藏夹文件夹") {
                    state.draft.collect_dir = dir.to_string_lossy().into_owned();
                }
            }
            if subtle_pill_button(ui, &p, icons::FOLDER, "打开", "在资源管理器里打开目录")
                .clicked()
            {
                let dir = state.draft.collect_dir();
                let _ = std::fs::create_dir_all(&dir);
                let _ = shell::open_path(&dir);
            }
        });
        hint(
            ui,
            &format!(
                "一键收藏直接保存原图 PNG，不弹保存框。当前：{}",
                state.draft.collect_dir().display()
            ),
        );
    });

    card_group(ui, icons::FILE_IMAGE, "命名与格式", |ui| {
        control_row_w(
            ui,
            "文件名模板",
            "可用占位：{date} {time} {w} {h}",
            224.0,
            |ui| {
                ui.add_sized(
                    [220.0, 28.0],
                    egui::TextEdit::singleline(&mut state.draft.save_filename)
                        .hint_text("clippin_{date}_{time}"),
                );
            },
        );
        hint(
            ui,
            &format!(
                "预览文件名：{}.{}",
                state.draft.file_stem(1920, 1080),
                state.draft.image_ext()
            ),
        );

        row_divider(ui);

        control_row_w(
            ui,
            "默认图像格式",
            "普通截图推荐无损 PNG；长截图与照片可用 JPG 节省体积",
            210.0,
            |ui| {
                segmented_pills(
                    ui,
                    &p,
                    &mut state.draft.image_format,
                    &[("PNG（无损）", "png", None), ("JPG（轻量）", "jpg", None)],
                );
            },
        );

        if state.draft.image_format.eq_ignore_ascii_case("jpg") {
            row_divider(ui);
            control_row(ui, "JPG 压缩质量", "建议 88~92（单击输入或点 − / + 调整）", |ui| {
                number_box_u8(ui, &mut state.draft.jpg_quality, 10..=100, 2, " %");
            });
        }
    });
}

// ---------------------------------------------------------------- 剪贴板

fn clipboard_page(ui: &mut egui::Ui, state: &mut SettingsState) {
    let p = theme::current(ui);
    card_group(ui, icons::IMAGE, "悬浮放大预览", |ui| {
        control_row_w(
            ui,
            "悬浮放大预览触发方式",
            "支持高清放大图片与完整长文本，不抢焦点、不关闭剪贴板",
            312.0,
            |ui| {
                segmented_pills(
                    ui,
                    &p,
                    &mut state.draft.preview_trigger,
                    &[
                        ("悬停+Alt", "alt", None),
                        ("Space 开关", "space", None),
                        ("悬停自动", "hover", None),
                        ("关闭", "off", None),
                    ],
                );
            },
        );
    });

    card_group(ui, icons::TOOLS, "截图条目显示信息（拖拽排序 · 开启 2~3 项）", |ui| {
        let enabled = state.draft.image_info_list();
        let hdr_w = ui.available_width().max(220.0);
        ui.horizontal(|ui| {
            ui.set_min_width(hdr_w);
            ui.set_max_width(hdr_w);
            let txt_w = (hdr_w - 86.0).max(120.0);
            ui.allocate_ui_with_layout(
                egui::vec2(txt_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_max_width(txt_w);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(
                                "按住左侧拖拽握把调整显示顺序，右侧开关控制显隐（前 2 项显示在标题，第 3 项显示在副标题）。",
                            )
                            .small()
                            .color(p.weak),
                        )
                        .wrap(),
                    );
                },
            );
            ui.allocate_ui_with_layout(
                egui::vec2(76.0, 0.0),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    egui::Frame::new()
                        .fill(p.sel)
                        .corner_radius(6)
                        .inner_margin(egui::Margin::symmetric(8, 2))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(format!("已选 {} / 3", enabled.len()))
                                    .small()
                                    .strong()
                                    .color(p.accent),
                            );
                        });
                },
            );
        });

        let mut order = enabled.clone();
        for key in clippin_core::config::IMAGE_INFO_FIELD_KEYS {
            if !order.iter().any(|k| k == key) {
                order.push(key.to_owned());
            }
        }
        let field_meta = |k: &str| -> (&'static str, &'static str) {
            match k {
                "daily_seq" => ("每日自动编号", "按每天截图顺序显示「截图1、截图2…」"),
                "time" => ("截图时间", "精确到秒（14:23:05 / 跨天含日期）"),
                "dims" => ("分辨率尺寸", "显示宽高像素（1,920×1,080）"),
                "source" => ("来源应用", "记录截图时前景窗口名称（Chrome / 微信）"),
                "size" => ("文件体积", "显示图片占用大小（186 KB）"),
                "ratio" => ("画幅比例", "常见标准比例（16:9 / 4:3 / 1:1）"),
                _ => ("未知字段", ""),
            }
        };

        let mut changed_fields: Option<Vec<String>> = None;
        let pointer_y = ui.ctx().input(|i| i.pointer.interact_pos().map(|pos| pos.y));
        let pointer_down = ui.ctx().input(|i| i.pointer.primary_down());
        let mut row_rects: Vec<egui::Rect> = Vec::with_capacity(order.len());
        let mut target_slot: Option<usize> = None;

        for (idx_row, key) in order.iter().enumerate() {
            if idx_row > 0 {
                row_divider(ui);
            }
            let on = enabled.iter().any(|k| k == key);
            let mut flag = on;
            let can_toggle = if on {
                enabled.len() > 2
            } else {
                enabled.len() < 3
            };
            let (title, sub) = field_meta(key);
            let is_dragging = state.drag_info_field == Some(idx_row);

            let row_frame = egui::Frame::new()
                .fill(if is_dragging {
                    p.sel
                } else {
                    egui::Color32::TRANSPARENT
                })
                .stroke(if is_dragging {
                    egui::Stroke::new(1.0, p.accent)
                } else {
                    egui::Stroke::NONE
                })
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(6, 4));
            let inner = row_frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (grip_rect, grip_resp) =
                        ui.allocate_exact_size(egui::vec2(22.0, 24.0), egui::Sense::drag());
                    ui.painter().text(
                        grip_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        clippin_ui_kit::IconId::Grip.code().to_string(),
                        icons::font(16.0),
                        if is_dragging || grip_resp.hovered() {
                            p.accent
                        } else {
                            p.weak
                        },
                    );
                    let label_resp = ui.add(
                        egui::Label::new(egui::RichText::new(title).color(if on {
                            p.text
                        } else {
                            p.weak
                        }))
                        .sense(egui::Sense::drag()),
                    );
                    ui.label(egui::RichText::new(sub).small().color(p.weak));
                    if grip_resp.hovered() || label_resp.hovered() {
                        ui.ctx().set_cursor_icon(if is_dragging {
                            egui::CursorIcon::Grabbing
                        } else {
                            egui::CursorIcon::Grab
                        });
                    }
                    if grip_resp.drag_started() || label_resp.drag_started() {
                        state.drag_info_field = Some(idx_row);
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_enabled_ui(can_toggle, |ui| {
                            if fluent_toggle(ui, &mut flag).changed() {
                                let mut next_enabled = enabled.clone();
                                if flag && next_enabled.len() < 3 {
                                    if !next_enabled.iter().any(|k| k == key) {
                                        next_enabled.push(key.clone());
                                    }
                                    changed_fields = Some(next_enabled);
                                } else if !flag && next_enabled.len() > 2 {
                                    next_enabled.retain(|k| k != key);
                                    changed_fields = Some(next_enabled);
                                }
                            }
                        });
                        let enabled_idx = enabled.iter().position(|k| k == key);
                        if ui
                            .add_enabled(
                                enabled_idx.is_some_and(|idx| idx + 1 < enabled.len()),
                                egui::Button::new("↓").frame(false),
                            )
                            .clicked()
                        {
                            if let Some(idx) = enabled_idx {
                                let mut r = enabled.clone();
                                r.swap(idx, idx + 1);
                                changed_fields = Some(r);
                            }
                        }
                        if ui
                            .add_enabled(
                                enabled_idx.is_some_and(|idx| idx > 0),
                                egui::Button::new("↑").frame(false),
                            )
                            .clicked()
                        {
                            if let Some(idx) = enabled_idx {
                                let mut r = enabled.clone();
                                r.swap(idx - 1, idx);
                                changed_fields = Some(r);
                            }
                        }
                    });
                });
            });
            row_rects.push(inner.response.rect);
        }

        if let Some(from_idx) = state.drag_info_field {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(py) = pointer_y {
                let mut slot = row_rects.len();
                for (i, r) in row_rects.iter().enumerate() {
                    if py < r.center().y {
                        slot = i;
                        break;
                    }
                }
                target_slot = Some(slot);
                if !row_rects.is_empty() {
                    let y_line = if slot < row_rects.len() {
                        row_rects[slot].top() - 1.0
                    } else {
                        row_rects[row_rects.len() - 1].bottom() + 1.0
                    };
                    let x0 = row_rects[0].left();
                    let x1 = row_rects[0].right();
                    ui.painter().line_segment(
                        [egui::pos2(x0, y_line), egui::pos2(x1, y_line)],
                        egui::Stroke::new(2.5, p.accent),
                    );
                    ui.painter()
                        .circle_filled(egui::pos2(x0 + 3.0, y_line), 3.5, p.accent);
                }
            }
            if !pointer_down {
                if let Some(slot) = target_slot {
                    if from_idx < order.len() {
                        let moved = order.remove(from_idx);
                        let insert_at = if slot > from_idx {
                            (slot - 1).min(order.len())
                        } else {
                            slot.min(order.len())
                        };
                        order.insert(insert_at, moved);
                        let next_enabled: Vec<String> = order
                            .iter()
                            .filter(|k| enabled.iter().any(|e| e == *k))
                            .cloned()
                            .collect();
                        if next_enabled != enabled {
                            changed_fields = Some(next_enabled);
                        }
                    }
                }
                state.drag_info_field = None;
            }
        }

        if let Some(next_list) = changed_fields {
            state.draft.set_image_info_list(&next_list);
        }

        row_divider(ui);
        let active_now = state.draft.image_info_list();
        let sample_parts: Vec<&str> = active_now
            .iter()
            .map(|k| match k.as_str() {
                "daily_seq" => "截图3",
                "time" => "14:23:05",
                "dims" => "1,920×1,080",
                "source" => "Chrome",
                "size" => "186 KB",
                "ratio" => "16:9",
                _ => "",
            })
            .filter(|s| !s.is_empty())
            .collect();
        let split = sample_parts.len().min(2);
        let preview_title = sample_parts[..split].join(" · ");
        let mut sub_parts = sample_parts[split..].to_vec();
        sub_parts.push("PNG");
        sub_parts.push("刚刚");
        let preview_sub = sub_parts.join(" · ");
        egui::Frame::new()
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.0, p.line))
            .corner_radius(7)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("预览").small().color(p.accent));
                    ui.label(icons::bold_text(&preview_title, 12.5, p.text));
                    ui.label(egui::RichText::new(format!("·  {preview_sub}")).small().color(p.weak));
                });
            });
    });

    card_group(ui, icons::DATABASE, "历史容量", |ui| {
        control_row(ui, "最多保留条数", "超出自动清理最早未置顶记录（置顶不受限制）", |ui| {
            number_box_usize(ui, &mut state.draft.max_items, 100..=20_000, 100, " 条");
        });
        row_divider(ui);
        control_row(ui, "历史保留天数", "超过该天数的未置顶记录自动清理", |ui| {
            number_box_i64(ui, &mut state.draft.max_days, 1..=3650, 5, " 天");
        });
        row_divider(ui);
        control_row(ui, "单条文本上限", "防止巨型文本撑大数据库，超出截断保存", |ui| {
            number_box_usize(ui, &mut state.draft.max_text_kb, 1..=4096, 32, " KB");
        });
    });

    card_group(ui, icons::CHECK2, "采集与隐私保护", |ui| {
        toggle_row(
            ui,
            "记录剪贴板图片",
            "开启后自动生成缩略图并存入本地历史库",
            &mut state.draft.store_images,
        );
        row_divider(ui);
        toggle_row(
            ui,
            "表情包 / 收藏图自动压缩",
            "收藏表情时自动等比缩小，加快发送与加载速度",
            &mut state.draft.emoji_auto_compress,
        );
        if state.draft.emoji_auto_compress {
            control_row(ui, "表情包最长边", "超过该像素自动等比缩放（单击输入或微调）", |ui| {
                number_box_u32(ui, &mut state.draft.emoji_max_px, 64..=1024, 32, " px");
            });
        }
        row_divider(ui);
        toggle_row(
            ui,
            "自动跳过敏感令牌",
            "检测疑似 API Key / 私钥 / JWT 时跳过入库",
            &mut state.draft.skip_sensitive,
        );
        row_divider(ui);
        toggle_row(
            ui,
            "严格隐私模式",
            "无法识别来源进程名时宁可不记录，适合密码管理器高频用户",
            &mut state.draft.privacy_strict,
        );
        row_divider(ui);
        control_row_w(
            ui,
            "排除来源应用",
            "逗号或分号分隔进程名（不区分大小写，可省略 .exe）",
            224.0,
            |ui| {
                ui.add_sized(
                    [220.0, 28.0],
                    egui::TextEdit::singleline(&mut state.draft.exclude_apps)
                        .hint_text("KeePass.exe, 1Password.exe"),
                );
            },
        );
    });
}

// ---------------------------------------------------------------- 热键

/// 当前生效方案的中文名。
pub(crate) fn scheme_label(cfg: &Config) -> &'static str {
    ProfileId::parse(&cfg.shot_profile)
        .unwrap_or(ProfileId::Legacy)
        .label()
}

/// 预览切换：只计算变更列表与冲突，不改配置。
pub(crate) fn scheme_preview(cfg: &Config, to: ProfileId) -> SwitchPlan {
    let current = BindingProfile::from_config(cfg);
    current.plan_switch(to, &shot_actions::global_hotkeys(cfg))
}

/// 应用切换（含冲突保护）。被冲突阻止时返回可读原因，配置保持原样。
pub(crate) fn apply_scheme_switch(cfg: &mut Config, to: ProfileId) -> Result<SwitchPlan, String> {
    let plan = scheme_preview(cfg, to);
    if plan.blocked() {
        return Err(plan.conflicts.join("；"));
    }
    if !shot_actions::switch_in_config(cfg, to) {
        return Err("方案切换被冲突阻止，配置未改动".to_owned());
    }
    Ok(plan)
}

/// 恢复切换前的原方案（含自定义键）。
pub(crate) fn restore_scheme(cfg: &mut Config) -> Result<ProfileId, String> {
    shot_actions::restore_in_config(cfg).ok_or_else(|| "没有可恢复的原方案".to_owned())
}

fn danger_color(dark: bool) -> egui::Color32 {
    let [r, g, b] = UiRole::Danger.rgb(if dark { UiTheme::Dark } else { UiTheme::Light });
    egui::Color32::from_rgb(r, g, b)
}

fn hotkey_page(ui: &mut egui::Ui, state: &mut SettingsState) {
    let p = theme::current(ui);
    let danger = danger_color(p.dark);
    card_group(ui, icons::CROP, "截图动作方案", |ui| {
        ui.horizontal_wrapped(|ui| {
            egui::Frame::new()
                .fill(p.sel)
                .stroke(egui::Stroke::new(1.0, p.accent.gamma_multiply(0.4)))
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!("当前方案：{}", scheme_label(&state.draft)))
                            .small()
                            .strong()
                            .color(p.accent),
                    );
                });
            let is_quick = ProfileId::parse(&state.draft.shot_profile) == Some(ProfileId::Quick);
            if !is_quick
                && subtle_pill_button(
                    ui,
                    &p,
                    icons::RELOAD,
                    "预览切换到快捷截图",
                    "先看变更列表与冲突，确认后才切换",
                )
                .clicked()
            {
                state.scheme_preview = Some(scheme_preview(&state.draft, ProfileId::Quick));
            }
            if !state.draft.shot_bindings_prev.is_empty()
                && subtle_pill_button(
                    ui,
                    &p,
                    icons::UNDO,
                    "恢复原方案",
                    "恢复切换前的按键绑定（包括你自定义过的键）",
                )
                .clicked()
            {
                match restore_scheme(&mut state.draft) {
                    Ok(id) => {
                        state.scheme_preview = None;
                        state.status = Some((format!("已恢复{}", id.label()), true));
                    }
                    Err(err) => state.status = Some((err, false)),
                }
            }
        });
        if let Some(plan) = state.scheme_preview.clone() {
            egui::Frame::new()
                .fill(p.sel)
                .stroke(egui::Stroke::new(1.0, p.accent))
                .corner_radius(8)
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!("{} → {}", plan.from.label(), plan.to.label()))
                            .strong(),
                    );
                    for line in plan.describe_changes().lines() {
                        ui.label(egui::RichText::new(line).small());
                    }
                    for conflict in &plan.conflicts {
                        ui.label(
                            egui::RichText::new(format!("冲突：{conflict}"))
                                .small()
                                .color(danger),
                        );
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if !plan.blocked()
                            && subtle_pill_button(
                                ui,
                                &p,
                                icons::CHECK2,
                                "确认切换",
                                "应用这份变更列表；原方案会保存供恢复",
                            )
                            .clicked()
                        {
                            match apply_scheme_switch(&mut state.draft, plan.to) {
                                Ok(_) => {
                                    state.scheme_preview = None;
                                    state.status = Some(("已切换方案，正在生效".to_owned(), true));
                                    state.dirty_at = Some(Instant::now());
                                }
                                Err(err) => state.status = Some((err, false)),
                            }
                        }
                        if subtle_pill_button(ui, &p, icons::X_LG, "取消", "不应用这次切换")
                            .clicked()
                        {
                            state.scheme_preview = None;
                        }
                    });
                });
        }
        hint(
            ui,
            "切换前先列出变更与冲突；只改截图窗口内的动作键，不影响全局热键，确认后可一键还原。",
        );
    });

    card_group(ui, icons::KEYBOARD, "全局热键", |ui| {
        egui::Grid::new("hotkey-grid")
            .num_columns(3)
            .spacing([12.0, 10.0])
            .show(ui, |ui| {
                hotkey_row(ui, state, Rec::HotkeyPanel, "历史面板", "Ctrl+Shift+V");
                hotkey_row(ui, state, Rec::HotkeyCapture, "区域截图", "Ctrl+Shift+A");
                hotkey_row(ui, state, Rec::HotkeySearch, "呼出并搜索", "Ctrl+Shift+F");
            });
        hint(
            ui,
            "点「录制」后按下组合键即可，Esc 取消；也支持手输，冲突会实时提示。",
        );
    });

    card_group(ui, icons::CLIPBOARD, "面板内快捷键", |ui| {
        egui::Grid::new("panel-binding-grid")
            .num_columns(3)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                key_row(ui, state, Rec::KeyPaste, "粘贴选中项", "Enter");
                key_row(ui, state, Rec::KeyCopy, "只复制不粘贴", "Ctrl+C");
                key_row(ui, state, Rec::KeyPin, "置顶 / 取消置顶", "Ctrl+P");
                key_row(ui, state, Rec::KeyDelete, "删除选中", "Delete");
                key_row(ui, state, Rec::KeyClose, "关闭面板", "Esc");
            });
        hint(
            ui,
            "支持单键（Enter / Delete / Esc）或组合键。方向键与 Tab 切换筛选为固定键。",
        );
    });

    card_group(ui, icons::CROP, "截图工具内快捷键", |ui| {
        egui::Grid::new("overlay-keys")
            .num_columns(3)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                key_row(ui, state, Rec::ShotConfirm, "确认并复制", "Enter");
                key_row(ui, state, Rec::ShotCopy, "只复制", "Ctrl+C");
                key_row(ui, state, Rec::ShotSave, "另存为（选择位置）", "Ctrl+S");
                key_row(
                    ui,
                    state,
                    Rec::ShotQuickSave,
                    "快速保存（已验证目录）",
                    "未绑定",
                );
                key_row(ui, state, Rec::ShotPin, "贴图到屏幕", "Ctrl+T");
                key_row(ui, state, Rec::ShotScroll, "滚动长截图", "L");
                key_row(ui, state, Rec::ShotOcr, "识别文字（OCR）", "Shift+C");
                key_row(ui, state, Rec::ShotScreen, "当前屏 / 虚拟桌面", "Ctrl+A");
                key_row(ui, state, Rec::ShotUndo, "撤销", "Ctrl+Z");
                key_row(ui, state, Rec::ShotRedo, "重做", "Ctrl+Y");
                key_row(ui, state, Rec::ShotBack, "退回重选 / 返回", "Backspace");
                key_row(ui, state, Rec::ShotClose, "退出截图", "Esc");
            });
        hint(
            ui,
            "留空表示未绑定；截图窗口每次启动读取最新配置。",
        );
    });
}

fn field_mut(draft: &mut Config, rec: Rec) -> &mut String {
    match rec {
        Rec::HotkeyPanel => &mut draft.hotkey,
        Rec::HotkeyCapture => &mut draft.capture_hotkey,
        Rec::HotkeySearch => &mut draft.search_hotkey,
        Rec::KeyPaste => &mut draft.key_paste,
        Rec::KeyCopy => &mut draft.key_copy,
        Rec::KeyPin => &mut draft.key_pin,
        Rec::KeyDelete => &mut draft.key_delete,
        Rec::KeyClose => &mut draft.key_close,
        Rec::ShotConfirm => &mut draft.key_shot_confirm,
        Rec::ShotCopy => &mut draft.key_shot_copy,
        Rec::ShotSave => &mut draft.key_shot_save,
        Rec::ShotPin => &mut draft.key_shot_pin,
        Rec::ShotScroll => &mut draft.key_shot_scroll,
        Rec::ShotUndo => &mut draft.key_shot_undo,
        Rec::ShotRedo => &mut draft.key_shot_redo,
        Rec::ShotBack => &mut draft.key_shot_back,
        Rec::ShotClose => &mut draft.key_shot_close,
        Rec::ShotQuickSave => &mut draft.key_shot_quick_save,
        Rec::ShotOcr => &mut draft.key_shot_ocr,
        Rec::ShotScreen => &mut draft.key_shot_screen,
    }
}

/// 全局热键一行：框内可直接改字，也可以点「录制」按一遍。
fn hotkey_row(
    ui: &mut egui::Ui,
    state: &mut SettingsState,
    rec: Rec,
    label: &str,
    placeholder: &str,
) {
    let p = theme::current(ui);
    let recording = state.recording == Some(rec);
    let spec = field_mut(&mut state.draft, rec).clone();
    let bad_format = hotkey::parse(&spec).is_none();
    let conflict = state.conflicts.get(&spec).cloned();
    let same = match rec {
        Rec::HotkeyPanel => {
            state.draft.hotkey.eq_ignore_ascii_case(&state.draft.capture_hotkey)
                || state.draft.hotkey.eq_ignore_ascii_case(&state.draft.search_hotkey)
        }
        Rec::HotkeyCapture => {
            state.draft.capture_hotkey.eq_ignore_ascii_case(&state.draft.hotkey)
                || state
                    .draft
                    .capture_hotkey
                    .eq_ignore_ascii_case(&state.draft.search_hotkey)
        }
        Rec::HotkeySearch => {
            state.draft.search_hotkey.eq_ignore_ascii_case(&state.draft.hotkey)
                || state
                    .draft
                    .search_hotkey
                    .eq_ignore_ascii_case(&state.draft.capture_hotkey)
        }
        _ => false,
    };

    ui.label(label);
    {
        let target = field_mut(&mut state.draft, rec);
        ui.add_sized(
            [170.0, 28.0],
            egui::TextEdit::singleline(target)
                .hint_text(placeholder)
                .font(egui::TextStyle::Monospace)
                .text_color(if bad_format { p.accent } else { p.text })
                .interactive(!recording),
        );
    }
    ui.horizontal(|ui| {
        let text = if recording { "按组合键…" } else { "录制" };
        let tip = if recording {
            "正在录制，按下组合键；Esc 取消"
        } else {
            "点一下再按组合键，自动填写"
        };
        if subtle_pill_button(ui, &p, icons::RECORD, text, tip).clicked() {
            state.recording = if recording { None } else { Some(rec) };
            state.rec_start = if recording {
                None
            } else {
                Some(std::time::Instant::now())
            };
            if !recording {
                state.probed.clear();
            }
        }
        if recording {
            ui.spinner();
            let waited = state
                .rec_start
                .map(|t| t.elapsed().as_secs_f32())
                .unwrap_or(0.0);
            if waited > 4.0 {
                ui.label(
                    egui::RichText::new("没收到按键 · 可能被别的程序占着，也可以直接在框里改")
                        .small()
                        .color(p.danger),
                );
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(300));
        } else if bad_format {
            ui.label(egui::RichText::new("格式不对").small().color(p.accent));
        } else if same {
            ui.label(
                egui::RichText::new("和另一个热键重复")
                    .small()
                    .color(p.danger),
            );
        } else if let Some(reason) = conflict {
            ui.label(
                egui::RichText::new(format!("⚠ {reason}"))
                    .small()
                    .color(p.danger),
            )
            .on_hover_text("这个组合键已被其他程序注册，换一个，或先关掉占用它的程序");
        }
    });
    ui.end_row();
}

/// 面板内快捷键一行：允许单键，所以校验放宽。
fn key_row(ui: &mut egui::Ui, state: &mut SettingsState, rec: Rec, label: &str, placeholder: &str) {
    let p = theme::current(ui);
    let recording = state.recording == Some(rec);
    let spec = field_mut(&mut state.draft, rec).clone();
    let optional = matches!(rec, Rec::ShotQuickSave | Rec::ShotOcr | Rec::ShotScreen);
    let bad = !(optional && spec.trim().is_empty()) && !hotkey::valid_loose(&spec);

    ui.label(label);
    {
        let target = field_mut(&mut state.draft, rec);
        ui.add_sized(
            [150.0, 28.0],
            egui::TextEdit::singleline(target)
                .hint_text(placeholder)
                .font(egui::TextStyle::Monospace)
                .text_color(if bad { p.accent } else { p.text })
                .interactive(!recording),
        );
    }
    ui.horizontal(|ui| {
        let text = if recording { "按键…" } else { "录制" };
        if subtle_pill_button(ui, &p, icons::RECORD, text, "点一下，然后按想用的键").clicked() {
            state.recording = if recording { None } else { Some(rec) };
            state.rec_start = if recording {
                None
            } else {
                Some(std::time::Instant::now())
            };
        }
        if recording {
            ui.spinner();
            let waited = state
                .rec_start
                .map(|t| t.elapsed().as_secs_f32())
                .unwrap_or(0.0);
            if waited > 4.0 {
                ui.label(
                    egui::RichText::new("没收到按键 · 也可以直接在框里改")
                        .small()
                        .color(p.danger),
                );
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(300));
        } else if bad {
            ui.label(egui::RichText::new("认不出这个键").small().color(p.accent));
        }
    });
    ui.end_row();
}

/// 录制期间从事件流里捞一次按键。
fn capture_hotkey(ui: &mut egui::Ui, state: &mut SettingsState) {
    let Some(rec) = state.recording else {
        return;
    };
    let loose = !matches!(
        rec,
        Rec::HotkeyPanel | Rec::HotkeyCapture | Rec::HotkeySearch
    );
    let mut picked: Option<String> = None;
    let mut cancel = false;
    ui.ctx().input(|i| {
        for event in &i.events {
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            {
                if *key == egui::Key::Escape && !loose {
                    cancel = true;
                } else if let Some(name) = key_name(*key) {
                    let spec = spec_from(*modifiers, name, loose);
                    if !spec.is_empty() {
                        picked = Some(spec);
                    }
                }
            }
        }
    });
    if cancel {
        state.recording = None;
        state.rec_start = None;
        return;
    }
    if let Some(spec) = picked {
        *field_mut(&mut state.draft, rec) = spec;
        state.recording = None;
        state.rec_start = None;
        state.probed.clear();
        state.dirty_at = Some(Instant::now());
    }
    ui.ctx().request_repaint();
}

fn spec_from(mods: egui::Modifiers, key: &str, loose: bool) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if mods.ctrl || mods.command {
        parts.push("Ctrl");
    }
    if mods.shift {
        parts.push("Shift");
    }
    if mods.alt {
        parts.push("Alt");
    }
    if mods.mac_cmd {
        parts.push("Win");
    }
    if parts.is_empty() && !loose {
        return String::new();
    }
    parts.push(key);
    parts.join("+")
}

fn key_name(key: egui::Key) -> Option<&'static str> {
    use egui::Key::*;
    Some(match key {
        A => "A",
        B => "B",
        C => "C",
        D => "D",
        E => "E",
        F => "F",
        G => "G",
        H => "H",
        I => "I",
        J => "J",
        K => "K",
        L => "L",
        M => "M",
        N => "N",
        O => "O",
        P => "P",
        Q => "Q",
        R => "R",
        S => "S",
        T => "T",
        U => "U",
        V => "V",
        W => "W",
        X => "X",
        Y => "Y",
        Z => "Z",
        Num0 => "0",
        Num1 => "1",
        Num2 => "2",
        Num3 => "3",
        Num4 => "4",
        Num5 => "5",
        Num6 => "6",
        Num7 => "7",
        Num8 => "8",
        Num9 => "9",
        F1 => "F1",
        F2 => "F2",
        F3 => "F3",
        F4 => "F4",
        F5 => "F5",
        F6 => "F6",
        F7 => "F7",
        F8 => "F8",
        F9 => "F9",
        F10 => "F10",
        F11 => "F11",
        F12 => "F12",
        Space => "Space",
        Enter => "Enter",
        Tab => "Tab",
        Backspace => "Backspace",
        Delete => "Delete",
        Home => "Home",
        End => "End",
        PageUp => "PageUp",
        PageDown => "PageDown",
        ArrowUp => "Up",
        ArrowDown => "Down",
        ArrowLeft => "Left",
        ArrowRight => "Right",
        _ => return None,
    })
}

// ---------------------------------------------------------------- 维护

fn maintenance(ui: &mut egui::Ui, state: &mut SettingsState) {
    let p = theme::current(ui);
    card_group(ui, icons::FOLDER, "目录与日志", |ui| {
        ui.horizontal_wrapped(|ui| {
            if subtle_pill_button(ui, &p, icons::FOLDER_OPEN, "截图目录", "截图默认落在这里")
                .clicked()
            {
                let dir = state.draft.save_dir();
                let _ = std::fs::create_dir_all(&dir);
                let _ = shell::open_path(&dir);
            }
            if subtle_pill_button(ui, &p, icons::DATABASE, "数据目录", "数据库、图片与日志")
                .clicked()
            {
                let _ = shell::open_path(&clippin_core::paths::data_dir());
            }
            if subtle_pill_button(ui, &p, icons::FILE_TEXT, "配置文件", "config.toml").clicked() {
                let _ = shell::open_path(&clippin_core::paths::config_path());
            }
            if subtle_pill_button(ui, &p, icons::INFO, "运行日志", "查看 clippin.log 排查问题")
                .clicked()
            {
                let log = clippin_core::paths::log_path();
                if log.exists() {
                    let _ = shell::open_path(&log);
                } else {
                    state.status = Some(("日志文件尚未生成".to_owned(), true));
                }
            }
        });
        let mode_note = if clippin_core::paths::is_portable() {
            format!(
                "当前为便携模式（检测到 portable.txt），数据存放在：{}",
                clippin_core::paths::data_dir().display()
            )
        } else {
            format!(
                "当前为标准模式；在程序目录放入空的 portable.txt 即可切换便携模式。当前数据目录：{}",
                clippin_core::paths::data_dir().display()
            )
        };
        hint(ui, &mode_note);
    });

    card_group(ui, icons::SAVE, "配置备份与迁移", |ui| {
        ui.horizontal_wrapped(|ui| {
            if subtle_pill_button(
                ui,
                &p,
                icons::SAVE,
                "导出配置…",
                "把当前全部设置保存为 TOML 备份文件",
            )
            .clicked()
            {
                if let Some(path) = pick_config_file(true) {
                    match state.draft.export_to(&path) {
                        Ok(()) => {
                            state.status =
                                Some((format!("配置已导出到 {}", path.display()), true))
                        }
                        Err(err) => state.status = Some((format!("导出失败：{err:#}"), false)),
                    }
                }
            }
            if subtle_pill_button(
                ui,
                &p,
                icons::FOLDER_OPEN,
                "导入配置…",
                "从 TOML 备份恢复设置并即时应用（先校验后生效）",
            )
            .clicked()
            {
                if let Some(path) = pick_config_file(false) {
                    match Config::import_from(&path) {
                        Ok(imported) => {
                            state.draft = imported;
                            state.probed.clear();
                            state.failed_draft = None;
                            state.dirty_at = Some(Instant::now());
                            state.status = Some(("配置已导入，正在验证并应用…".to_owned(), true));
                        }
                        Err(err) => state.status = Some((format!("导入失败：{err:#}"), false)),
                    }
                }
            }
        });
        hint(
            ui,
            "导入前会校验所有热键与参数范围；若有冲突将自动拒绝并保留现有配置。",
        );
    });

    card_group(ui, icons::TOOLS, "维护动作", |ui| {
        ui.horizontal_wrapped(|ui| {
            if subtle_pill_button(ui, &p, icons::TRASH, "清空未收藏项", "保留置顶项，其余删除")
                .clicked()
            {
                let reply = clippin_core::ipc::call(&clippin_core::ipc::Request::ClearUnpinned);
                let ok = matches!(reply, Ok(clippin_core::ipc::Response::Ok));
                state.status = Some((
                    if ok {
                        "已清空未收藏项".to_owned()
                    } else {
                        "清空失败：daemon 没在跑？".to_owned()
                    },
                    ok,
                ));
            }
            if subtle_pill_button(
                ui,
                &p,
                icons::RELOAD,
                "重载配置",
                "改完 config.toml 不想重启 daemon 时用",
            )
            .clicked()
            {
                let _ = clippin_core::ipc::call(&clippin_core::ipc::Request::ReloadConfig);
                state.status = Some(("已通知 daemon 重载".to_owned(), true));
            }
        });
        hint(ui, "改动自动落盘并同步重注册热键与开机自启，无需重启 daemon。");
    });
}

/// 系统保存/打开配置文件对话框（用于导入导出 config.toml 备份）。
fn pick_config_file(save: bool) -> Option<std::path::PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_OVERWRITEPROMPT,
        OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let mut buf = vec![0u16; 1024];
    if save {
        for (i, c) in "clippin-config.toml"
            .encode_utf16()
            .take(buf.len() - 1)
            .enumerate()
        {
            buf[i] = c;
        }
    }
    let filter: Vec<u16> = "TOML 配置文件 (*.toml)\0*.toml\0所有文件 (*.*)\0*.*\0"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let def_ext: Vec<u16> = "toml".encode_utf16().chain(std::iter::once(0)).collect();
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = shell::foreground_window();
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrDefExt = def_ext.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.Flags = if save {
        OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST
    } else {
        OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST
    };
    let ok = unsafe {
        if save {
            GetSaveFileNameW(&mut ofn)
        } else {
            GetOpenFileNameW(&mut ofn)
        }
    };
    if ok == 0 {
        return None;
    }
    let end = buf.iter().position(|c| *c == 0).unwrap_or(0);
    let path = String::from_utf16_lossy(&buf[..end]);
    (!path.is_empty()).then(|| std::path::PathBuf::from(path))
}

fn pick_bg_image_file() -> Option<std::path::PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OPENFILENAMEW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST,
    };
    let mut buf = vec![0u16; 1024];
    let filter: Vec<u16> =
        "图片文件 (*.png;*.jpg;*.jpeg;*.bmp)\0*.png;*.jpg;*.jpeg;*.bmp\0所有文件\0*.*\0"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
    let title: Vec<u16> = "选择剪贴板自定义背景图片"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = shell::foreground_window();
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let end = buf.iter().position(|c| *c == 0).unwrap_or(0);
    let path = String::from_utf16_lossy(&buf[..end]);
    (!path.is_empty()).then(|| std::path::PathBuf::from(path))
}

/// 剪贴板外观实时微缩预览：实时展示主题强调色、纯色/图片背景、磨砂保护层与窗口不透明度效果。
fn render_clipboard_preview(ui: &mut egui::Ui, state: &mut SettingsState) {
    let p_ui = theme::current(ui);
    let preview_p = theme::palette_for(&state.draft);

    // 懒加载背景图片预览纹理
    let img_path = state.draft.panel_bg_image.trim().to_owned();
    if img_path.is_empty() {
        state.bg_preview_tex = None;
    } else {
        let need_load = match &state.bg_preview_tex {
            Some((cached, _)) => cached != &img_path,
            None => true,
        };
        if need_load {
            let loaded = std::fs::read(&img_path)
                .ok()
                .and_then(|bytes| image::load_from_memory(&bytes).ok())
                .map(|img| {
                    let scaled = if img.width() > 640 || img.height() > 640 {
                        img.thumbnail(640, 640)
                    } else {
                        img
                    };
                    let rgba = scaled.to_rgba8();
                    let ci = egui::ColorImage::from_rgba_unmultiplied(
                        [rgba.width() as usize, rgba.height() as usize],
                        rgba.as_raw(),
                    );
                    ui.ctx().load_texture(
                        format!("settings-bg-preview:{img_path}"),
                        ci,
                        egui::TextureOptions::LINEAR,
                    )
                });
            state.bg_preview_tex = Some((img_path.clone(), loaded));
        }
    }

    ui.horizontal(|ui| {
        ui.label(icons::bold_text("剪贴板实时预览", 13.0, p_ui.text));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let tag = if img_path.is_empty() {
                format!("窗口不透明度 {}%", state.draft.panel_opacity)
            } else {
                format!(
                    "窗口不透明度 {}% · 壁纸显现度 {}%",
                    state.draft.panel_opacity, state.draft.panel_bg_image_opacity
                )
            };
            ui.label(egui::RichText::new(tag).small().color(p_ui.weak));
        });
    });

    let stage_w = ui.available_width().clamp(260.0, 560.0);
    let stage_h = 196.0;
    let (stage, _) = ui.allocate_exact_size(egui::vec2(stage_w, stage_h), egui::Sense::hover());
    let painter = ui.painter().with_clip_rect(stage);

    // 模拟桌面底纹（柔和棋盘格 + 装饰色块，直观反馈剪贴板窗口不透明度透底效果）
    let cell = 14.0;
    let (c_a, c_b) = if p_ui.dark {
        (
            egui::Color32::from_rgb(36, 44, 58),
            egui::Color32::from_rgb(28, 35, 48),
        )
    } else {
        (
            egui::Color32::from_rgb(228, 234, 243),
            egui::Color32::from_rgb(214, 223, 236),
        )
    };
    painter.rect_filled(stage, 10.0, c_a);
    let cols = (stage.width() / cell).ceil() as i32;
    let rows = (stage.height() / cell).ceil() as i32;
    for r in 0..rows {
        for c in 0..cols {
            if (r + c) % 2 == 1 {
                let cr = egui::Rect::from_min_size(
                    egui::pos2(stage.left() + c as f32 * cell, stage.top() + r as f32 * cell),
                    egui::vec2(cell, cell),
                );
                painter.rect_filled(cr, 0.0, c_b);
            }
        }
    }
    // 桌面抽象装饰圆，让半透明效果一目了然
    painter.circle_filled(
        egui::pos2(stage.left() + 56.0, stage.top() + 44.0),
        46.0,
        preview_p.accent.gamma_multiply(0.32),
    );
    painter.circle_filled(
        egui::pos2(stage.right() - 52.0, stage.bottom() - 36.0),
        52.0,
        egui::Color32::from_rgba_unmultiplied(16, 185, 129, 75),
    );
    painter.rect_stroke(
        stage,
        10.0,
        egui::Stroke::new(1.0, p_ui.line),
        egui::StrokeKind::Inside,
    );

    // 居中微缩剪贴板窗口
    let win_w = (stage_w - 48.0).min(316.0);
    let win_h = 166.0;
    let win = egui::Rect::from_center_size(stage.center(), egui::vec2(win_w, win_h));
    let win_alpha = (state.draft.panel_opacity.clamp(55, 100) as f32 / 100.0).clamp(0.55, 1.0);
    let with_a = |c: egui::Color32, mul: f32| {
        let a = ((c.a() as f32) * mul).round().clamp(0.0, 255.0) as u8;
        egui::Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
    };

    // 柔和阴影
    painter.rect_filled(
        win.translate(egui::vec2(0.0, 4.0)),
        11.0,
        egui::Color32::from_black_alpha(38),
    );
    // 面板底色（带真实窗口不透明度）
    painter.rect_filled(win, 10.0, with_a(preview_p.card, win_alpha));

    // 若设置了自定义图片背景，按等比 cover 裁切绘制 + 磨砂文字保护层
    if let Some((_, Some(tex))) = &state.bg_preview_tex {
        let nat = tex.resolution_vec2();
        let scale = (win.width() / nat.x.max(1.0)).max(win.height() / nat.y.max(1.0));
        let vis_w = win.width() / (nat.x.max(1.0) * scale);
        let vis_h = win.height() / (nat.y.max(1.0) * scale);
        let u0 = (1.0 - vis_w) * 0.5;
        let v0 = (1.0 - vis_h) * 0.5;
        let uv = egui::Rect::from_min_max(
            egui::pos2(u0.clamp(0.0, 1.0), v0.clamp(0.0, 1.0)),
            egui::pos2((u0 + vis_w).clamp(0.0, 1.0), (v0 + vis_h).clamp(0.0, 1.0)),
        );
        let tint = egui::Color32::from_rgba_unmultiplied(
            255,
            255,
            255,
            (win_alpha * 255.0).round() as u8,
        );
        painter.with_clip_rect(win).image(tex.id(), win, uv, tint);
        let vis_pct = state.draft.panel_bg_image_opacity.clamp(5, 85) as f32 / 100.0;
        let scrim_a = ((1.0 - vis_pct) * win_alpha * 255.0).round().clamp(30.0, 245.0) as u8;
        painter.rect_filled(
            win,
            10.0,
            egui::Color32::from_rgba_unmultiplied(
                preview_p.card.r(),
                preview_p.card.g(),
                preview_p.card.b(),
                scrim_a,
            ),
        );
    }

    painter.rect_stroke(
        win,
        10.0,
        egui::Stroke::new(1.0, with_a(preview_p.line, win_alpha)),
        egui::StrokeKind::Inside,
    );

    // 迷你顶栏
    let brand = egui::Rect::from_min_size(
        egui::pos2(win.left() + 10.0, win.top() + 9.0),
        egui::vec2(18.0, 18.0),
    );
    painter.rect_filled(brand, 5.0, with_a(preview_p.accent, win_alpha));
    painter.text(
        brand.center(),
        egui::Align2::CENTER_CENTER,
        "C",
        icons::bold_font(11.0),
        with_a(egui::Color32::WHITE, win_alpha),
    );
    painter.text(
        egui::pos2(brand.right() + 6.0, brand.center().y),
        egui::Align2::LEFT_CENTER,
        "ClipPin",
        icons::bold_font(12.0),
        with_a(preview_p.text, win_alpha),
    );

    // 迷你分类栏
    let tabs_r = egui::Rect::from_min_size(
        egui::pos2(win.left() + 10.0, win.top() + 34.0),
        egui::vec2(174.0, 22.0),
    );
    painter.rect_filled(tabs_r, 6.0, with_a(preview_p.bg, 0.85 * win_alpha));
    let active_pill = egui::Rect::from_min_size(
        egui::pos2(tabs_r.left() + 2.0, tabs_r.top() + 2.0),
        egui::vec2(40.0, 18.0),
    );
    painter.rect_filled(active_pill, 4.5, with_a(preview_p.card, win_alpha));
    for (i, name) in ["全部", "文本", "图片", "文件"].iter().enumerate() {
        let tx = tabs_r.left() + 22.0 + i as f32 * 42.0;
        painter.text(
            egui::pos2(tx, tabs_r.center().y),
            egui::Align2::CENTER_CENTER,
            *name,
            egui::FontId::proportional(10.5),
            with_a(if i == 0 { preview_p.accent } else { preview_p.weak }, win_alpha),
        );
    }

    // 迷你列表项 1（选中态）
    let row1 = egui::Rect::from_min_size(
        egui::pos2(win.left() + 10.0, win.top() + 64.0),
        egui::vec2(win.width() - 20.0, 42.0),
    );
    painter.rect_filled(row1, 7.0, with_a(preview_p.sel, win_alpha));
    painter.rect_filled(
        egui::Rect::from_center_size(
            egui::pos2(row1.left() + 3.0, row1.center().y),
            egui::vec2(2.5, 18.0),
        ),
        1.2,
        with_a(preview_p.accent, win_alpha),
    );
    let ico1 = egui::Rect::from_min_size(
        egui::pos2(row1.left() + 10.0, row1.center().y - 12.0),
        egui::vec2(24.0, 24.0),
    );
    painter.rect_filled(ico1, 5.0, with_a(preview_p.accent, 0.18 * win_alpha));
    painter.text(
        ico1.center(),
        egui::Align2::CENTER_CENTER,
        icons::IMAGE.to_string(),
        icons::font(13.0),
        with_a(preview_p.accent, win_alpha),
    );
    painter.text(
        egui::pos2(ico1.right() + 8.0, row1.center().y - 6.0),
        egui::Align2::LEFT_CENTER,
        "截图1 · 15:18:02",
        icons::bold_font(11.5),
        with_a(preview_p.text, win_alpha),
    );
    painter.text(
        egui::pos2(ico1.right() + 8.0, row1.center().y + 8.0),
        egui::Align2::LEFT_CENTER,
        "1,920×1,080 · PNG · 刚刚",
        egui::FontId::proportional(9.5),
        with_a(preview_p.weak, win_alpha),
    );

    // 迷你列表项 2（普通态）
    let row2 = egui::Rect::from_min_size(
        egui::pos2(win.left() + 10.0, row1.bottom() + 6.0),
        egui::vec2(win.width() - 20.0, 42.0),
    );
    let ico2 = egui::Rect::from_min_size(
        egui::pos2(row2.left() + 10.0, row2.center().y - 12.0),
        egui::vec2(24.0, 24.0),
    );
    painter.rect_filled(ico2, 5.0, with_a(preview_p.bg, 0.9 * win_alpha));
    painter.text(
        ico2.center(),
        egui::Align2::CENTER_CENTER,
        icons::FILE_TEXT.to_string(),
        icons::font(13.0),
        with_a(preview_p.weak, win_alpha),
    );
    painter.text(
        egui::pos2(ico2.right() + 8.0, row2.center().y - 6.0),
        egui::Align2::LEFT_CENTER,
        "项目设计规范与发布清单",
        egui::FontId::proportional(11.5),
        with_a(preview_p.text, win_alpha),
    );
    painter.text(
        egui::pos2(ico2.right() + 8.0, row2.center().y + 8.0),
        egui::Align2::LEFT_CENTER,
        "文本 · 2 分钟前",
        egui::FontId::proportional(9.5),
        with_a(preview_p.weak, win_alpha),
    );

    if !img_path.is_empty() && state.bg_preview_tex.as_ref().is_some_and(|(_, t)| t.is_none()) {
        ui.label(
            egui::RichText::new("⚠ 无法读取该背景图片，请确认文件存在且为 PNG / JPG / BMP 格式")
                .small()
                .color(p_ui.danger),
        );
    }
}

fn about(ui: &mut egui::Ui) {
    let p = theme::current(ui);
    card_group(ui, icons::CLIPBOARD, "ClipPin", |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(icons::bold_text("ClipPin", 16.0, p.text));
            egui::Frame::new()
                .fill(p.sel)
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(8, 2))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                            .small()
                            .strong()
                            .color(p.accent),
                    );
                });
            if clippin_core::paths::is_portable() {
                egui::Frame::new()
                    .fill(p.bg)
                    .stroke(egui::Stroke::new(1.0, p.line))
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new("便携模式").small().color(p.weak));
                    });
            }
        });
        hint(
            ui,
            "剪贴板历史管理 + 截图贴图二合一桌面工具，纯 Rust + Win32 原生构建，常驻内存低至数 MB。",
        );
        row_divider(ui);
        ui.horizontal_wrapped(|ui| {
            hint(ui, "软件许可：Apache-2.0");
            hint(ui, "·");
            hint(ui, "图标：Microsoft Fluent System Icons（MIT）");
        });
    });

    card_group(ui, icons::TOOLS, "核心架构", |ui| {
        for (idx, (name, desc)) in [
            ("捕获与标注", "Win32 + GDI 自绘覆盖层，零重型前端框架，毫秒级弹出"),
            ("历史与设置", "egui + eframe（glow 后端），统一 Fluent 视觉与亮暗主题"),
            ("存储引擎", "SQLite（WAL 模式）+ SHA-256 内容指纹去重"),
            ("常驻后台", "独立轻量 daemon 单进程，托盘 + 全局热键 + 命名管道 IPC"),
        ]
        .iter()
        .enumerate()
        {
            if idx > 0 {
                row_divider(ui);
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(egui::RichText::new(*name).color(p.text));
                ui.add(egui::Label::new(egui::RichText::new(*desc).small().color(p.weak)).wrap());
            });
        }
    });
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod live_tests {
    use super::*;
    use clippin_core::config::Config;

    fn state() -> SettingsState {
        SettingsState::new(&Config::default(), 7)
    }

    #[test]
    fn settings_live_debounce_resets_on_last_edit() {
        let base = Instant::now();
        let mut dirty_for = None;
        let mut due = None;
        let mut draft = Config::default();
        let delay = Duration::from_millis(400);
        assert!(!debounce_due(&mut dirty_for, &mut due, &draft, base, delay));
        // 300ms 后再改一次：计时从最后一次编辑重新算
        draft.panel_font_size = 16.0;
        assert!(!debounce_due(
            &mut dirty_for,
            &mut due,
            &draft,
            base + Duration::from_millis(300),
            delay
        ));
        // 原截止点 base+400 还没到新截止点 base+700：不能提前应用
        assert!(!debounce_due(
            &mut dirty_for,
            &mut due,
            &draft,
            base + Duration::from_millis(650),
            delay
        ));
        assert!(debounce_due(
            &mut dirty_for,
            &mut due,
            &draft,
            base + Duration::from_millis(700),
            delay
        ));
    }

    #[test]
    fn settings_live_only_marks_saved_on_success() {
        let mut s = state();
        s.draft.panel_font_size = 16.0;
        let patch = clippin_core::config::diff_patch(&s.saved, &s.draft).unwrap();
        assert!(patch.contains("panel_font_size"));
        let retry = handle_apply_reply(&mut s, &patch, ApplyReply::Failed("热键被占用".into()));
        assert!(!retry);
        assert_ne!(s.saved.panel_font_size, 16.0, "失败绝不能更新 saved");
        assert_eq!(s.rev, 7);
        let (text, ok) = s.status.clone().unwrap();
        assert!(!ok);
        assert!(text.starts_with("未生效："), "{text}");

        let mut s2 = state();
        s2.draft.panel_font_size = 16.0;
        let retry = handle_apply_reply(&mut s2, &patch, ApplyReply::Applied(8));
        assert!(!retry);
        assert_eq!(s2.saved.panel_font_size, 16.0);
        assert_eq!(s2.rev, 8);
        assert_eq!(s2.status.as_ref().unwrap().0, "已生效");
    }

    #[test]
    fn settings_live_conflict_merges_snapshot_with_local_change() {
        let mut s = state();
        s.draft.panel_font_size = 16.0; // 本地改动
        let patch = clippin_core::config::diff_patch(&s.saved, &s.draft).unwrap();
        // 另一窗口已把 theme 改成 dark 并把 rev 推到 9
        let mut server = Config::default();
        server.theme = "dark".to_owned();
        let toml = clippin_core::config::config_to_toml(&server).unwrap();
        let retry = handle_apply_reply(&mut s, &patch, ApplyReply::Conflict { rev: 9, toml });
        assert!(retry, "冲突合并后应重试");
        assert_eq!(s.rev, 9);
        assert_eq!(s.saved.theme, "dark");
        assert_eq!(s.draft.theme, "dark", "必须保留另一窗口的修改");
        assert_eq!(s.draft.panel_font_size, 16.0, "本地修改不能丢");
    }

    #[test]
    fn settings_live_failure_does_not_spin_until_draft_changes() {
        let mut s = state();
        s.draft.theme = "dark".to_owned();
        handle_apply_reply(
            &mut s,
            "theme = \"dark\"\n",
            ApplyReply::Failed("磁盘只读".into()),
        );
        assert_eq!(
            s.failed_draft.as_ref(),
            Some(&s.draft),
            "同一草稿不应再次自动提交"
        );
        s.draft.theme = "light".to_owned();
        assert_ne!(
            s.failed_draft.as_ref(),
            Some(&s.draft),
            "改了草稿才允许重试"
        );
    }

    #[test]
    fn settings_live_rejects_duplicate_win_and_bad_values() {
        let mut c = Config::default();
        c.search_hotkey = c.hotkey.clone();
        assert!(c.validate().is_err(), "搜索热键与面板热键重复必须拒绝");
        let mut c = Config::default();
        c.key_shot_pin = "Win+S".to_owned();
        assert!(clippin_core::config::parse_combo(&c.key_shot_pin).is_none());
        assert!(c.validate().is_err());
        let mut c = Config::default();
        c.key_copy = c.key_paste.clone();
        assert!(c.validate().is_err());
        let mut c = Config::default();
        c.jpg_quality = 250;
        assert!(c.validate().is_err());
    }
}

#[cfg(test)]
mod shot_bindings_tests {
    use super::*;
    use clippin_core::config::Config;
    use clippin_core::shot_actions::ShotAction;

    fn legacy_custom() -> Config {
        let mut c = Config::legacy_default();
        c.key_shot_pin = "Ctrl+Alt+P".to_owned();
        c
    }

    #[test]
    fn shot_bindings_preview_lists_changes_before_switching() {
        let cfg = legacy_custom();
        let plan = scheme_preview(&cfg, ProfileId::Quick);
        assert_eq!(plan.from, ProfileId::Legacy);
        assert_eq!(plan.to, ProfileId::Quick);
        assert!(!plan.blocked());
        assert!(plan
            .changes
            .iter()
            .any(|c| c.action == ShotAction::QuickSave
                && c.from.is_empty()
                && c.to == "Ctrl+Shift+S"));
        assert!(plan
            .changes
            .iter()
            .any(|c| c.action == ShotAction::Pin && c.to == "Ctrl+T"));
        assert!(plan.describe_changes().contains("贴图"));
        assert_eq!(plan.conflicts.len(), 0);
        assert_eq!(cfg.shot_profile, "legacy");
        assert_eq!(cfg.key_shot_pin, "Ctrl+Alt+P");
    }

    #[test]
    fn shot_bindings_apply_and_restore_original_custom_keys() {
        let mut cfg = legacy_custom();
        let plan = apply_scheme_switch(&mut cfg, ProfileId::Quick).unwrap();
        assert_eq!(plan.to, ProfileId::Quick);
        assert_eq!(cfg.shot_profile, "quick");
        assert_eq!(cfg.key_shot_pin, "Ctrl+T");
        assert_eq!(cfg.key_shot_quick_save, "Ctrl+Shift+S");
        assert_eq!(cfg.key_shot_scroll, "L");
        assert_eq!(cfg.key_shot_ocr, "Shift+C");
        assert_eq!(cfg.key_shot_screen, "Ctrl+A");
        assert!(cfg.validate().is_ok());
        let id = restore_scheme(&mut cfg).unwrap();
        assert_eq!(id, ProfileId::Legacy);
        assert_eq!(cfg.shot_profile, "legacy");
        assert_eq!(cfg.key_shot_pin, "Ctrl+Alt+P");
        assert_eq!(cfg.key_shot_quick_save, "");
        assert!(cfg.shot_bindings_prev.is_empty());
        assert!(restore_scheme(&mut cfg).is_err());
    }

    #[test]
    fn shot_bindings_conflict_blocks_switch_and_keeps_config() {
        let mut cfg = legacy_custom();
        cfg.capture_hotkey = "Ctrl+T".to_owned();
        assert!(cfg.validate().is_ok(), "旧配置本身合法");
        let before = cfg.clone();
        let plan = scheme_preview(&cfg, ProfileId::Quick);
        assert!(plan.blocked());
        assert!(plan
            .conflicts
            .iter()
            .any(|c| c.contains("贴图") && c.contains("Ctrl+T")));
        let err = apply_scheme_switch(&mut cfg, ProfileId::Quick).unwrap_err();
        assert!(err.contains("Ctrl+T"));
        assert_eq!(cfg, before, "冲突时配置不得部分改动");
    }

    #[test]
    fn shot_bindings_hints_follow_effective_profile() {
        let legacy = legacy_custom();
        let quick = {
            let mut c = legacy.clone();
            apply_scheme_switch(&mut c, ProfileId::Quick).unwrap();
            c
        };
        let lh = BindingProfile::from_config(&legacy);
        let qh = BindingProfile::from_config(&quick);
        assert!(lh.hint(ShotAction::Pin).contains("Ctrl+Alt+P"));
        assert!(qh.hint(ShotAction::Pin).contains("Ctrl+T"));
        assert!(lh.hint(ShotAction::QuickSave).contains("未绑定"));
        assert!(qh.hint(ShotAction::QuickSave).contains("Ctrl+Shift+S"));
        assert!(qh.hint(ShotAction::Ocr).contains("Shift+C"));
        assert!(lh.hint(ShotAction::ScrollCapture).contains("Ctrl+Shift+S"));
        assert_eq!(scheme_label(&legacy), "原版习惯");
        assert_eq!(scheme_label(&quick), "快捷截图");
        assert!(quick.validate().is_ok());
    }
}
