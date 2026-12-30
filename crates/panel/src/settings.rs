//! 设置页：Windows 11 Fluent 风格分组卡片布局（左侧导航轨道 + 右侧表面卡片组）。
//!
//! 交互原则：**改了就生效**。没有保存按钮，改动停手 400ms 自动落盘，
//! 再通过 IPC 让 daemon 重新注册热键；热键格式不对或和别的程序冲突时不落盘，
//! 只在行内提示，避免把用户敲到一半的组合键写进配置。

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const GITHUB_REPO_URL: &str = "https://github.com/witlax/ClipPin";
const GITHUB_RELEASES_URL: &str = "https://github.com/witlax/ClipPin/releases";
const GITHUB_ISSUES_URL: &str = "https://github.com/witlax/ClipPin/issues";
const GITHUB_LATEST_API: &str = "https://api.github.com/repos/witlax/ClipPin/releases/latest";

#[derive(Debug, Clone, PartialEq, Eq)]
enum UpdateResult {
    UpToDate(String),
    Available { latest: String, url: String },
    Error(String),
}

enum UpdateState {
    Idle,
    Checking(mpsc::Receiver<UpdateResult>),
    Done(UpdateResult),
}

use eframe::egui;
use clippin_core::config::Config;
use clippin_core::i18n::{self, is_en, tr};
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
            Tab::General => tr("通用", "General"),
            Tab::Capture => tr("截图", "Capture"),
            Tab::Save => tr("保存", "Save"),
            Tab::Clipboard => tr("剪贴板", "Clipboard"),
            Tab::Hotkey => tr("热键", "Hotkeys"),
            Tab::Maintenance => tr("维护", "Maintenance"),
            Tab::About => tr("关于", "About"),
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Tab::General => tr(
                "主题外观、界面语言、字体大小与开机启动",
                "Appearance, language, font size, and startup behavior",
            ),
            Tab::Capture => tr(
                "截图后默认动作、工具栏排序与选区遮罩",
                "Post-capture actions, toolbar order, and overlay dimming",
            ),
            Tab::Save => tr(
                "截图与收藏夹的默认目录、命名规则与格式",
                "Default folders, filename template, and image format",
            ),
            Tab::Clipboard => tr(
                "历史保留容量、表情包压缩与隐私过滤规则",
                "History retention, sticker compression, and privacy filters",
            ),
            Tab::Hotkey => tr(
                "全局唤醒热键、面板快捷键与截图动作方案",
                "Global hotkeys, panel shortcuts, and capture key profiles",
            ),
            Tab::Maintenance => tr(
                "数据目录、配置备份迁移与历史清理维护",
                "Data folders, config backup/restore, and history cleanup",
            ),
            Tab::About => tr(
                "版本信息、项目主页、检查更新与开源许可",
                "Version, GitHub repository, updates, and license",
            ),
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
    /// GitHub Release 更新检查状态（后台非阻塞）。
    update_state: UpdateState,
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
            update_state: UpdateState::Idle,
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
                                    tr("便携模式", "Portable Mode")
                                } else {
                                    tr("标准模式", "Standard Mode")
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
                            tr("恢复本页默认", "Reset Tab"),
                            tr(
                                "只把这一页的设置恢复出厂值，其它页不动",
                                "Reset settings on this tab to defaults",
                            ),
                        )
                        .clicked()
                    {
                        reset_tab(state, state.tab);
                        state.status = Some((
                            tr("本页已恢复默认", "Tab reset to defaults").to_owned(),
                            true,
                        ));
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
                        Tab::About => about(ui, state),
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
                invalid = Some(if is_en() {
                    format!("Hotkey {spec}: {reason}")
                } else {
                    format!("热键 {spec} {reason}")
                });
                break;
            }
        }
    }
    if let Some(reason) = invalid {
        if state.failed_draft.as_ref() != Some(&state.draft) {
            state.failed_draft = Some(state.draft.clone());
            state.status = Some((
                if is_en() {
                    format!("Not applied: {reason}")
                } else {
                    format!("未生效：{reason}")
                },
                false,
            ));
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
    state.status = Some((tr("应用中…", "Applying…").to_owned(), true));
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
            state.status = Some((tr("已生效", "Applied").to_owned(), true));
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
                    state.status = Some((
                        tr(
                            "已合并其他窗口的更改，正在重新应用",
                            "Merged changes from another window, re-applying…",
                        )
                        .to_owned(),
                        true,
                    ));
                    true
                }
                Err(err) => {
                    state.failed_draft = Some(state.draft.clone());
                    state.status = Some((
                        if is_en() {
                            format!("Not applied: {err:#}")
                        } else {
                            format!("未生效：{err:#}")
                        },
                        false,
                    ));
                    false
                }
            }
        }
        ApplyReply::Failed(reason) => {
            state.failed_draft = Some(state.draft.clone());
            state.status = Some((
                if is_en() {
                    format!("Not applied: {reason}")
                } else {
                    format!("未生效：{reason}")
                },
                false,
            ));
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
            state.draft.language = d.language;
            state.draft.theme = d.theme;
            state.draft.panel_font_size = d.panel_font_size;
            state.draft.panel_animations = d.panel_animations;
            state.draft.theme_accent = d.theme_accent;
            state.draft.panel_bg_color = d.panel_bg_color;
            state.draft.panel_opacity = d.panel_opacity;
            state.draft.panel_bg_image = d.panel_bg_image;
            state.draft.panel_bg_image_opacity = d.panel_bg_image_opacity;
            state.draft.start_with_windows = d.start_with_windows;
            i18n::set_lang_str(&state.draft.language);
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
        .on_hover_text(tr(
            "单击直接输入数值，回车确认；或点两侧 − / + 步进",
            "Click to type a value and press Enter, or use − / +",
        ));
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
        .on_hover_text(tr(
            "单击直接输入数值，回车确认；或点两侧 − / + 步进",
            "Click to type a value and press Enter, or use − / +",
        ));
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
        .on_hover_text(tr(
            "单击直接输入数值，回车确认；或点两侧 − / + 步进",
            "Click to type a value and press Enter, or use − / +",
        ));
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
        .on_hover_text(tr(
            "单击直接输入数值，回车确认；或点两侧 − / + 步进",
            "Click to type a value and press Enter, or use − / +",
        ));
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
        .on_hover_text(tr(
            "单击直接输入数值，回车确认；或点两侧 − / + 步进",
            "Click to type a value and press Enter, or use − / +",
        ));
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
    card_group(ui, icons::TRANSLATE, tr("界面语言", "Language"), |ui| {
        control_row_w(
            ui,
            tr("显示语言", "Display Language"),
            tr(
                "切换后立即应用于所有窗口（简体中文 / English）",
                "Switch UI language immediately across all windows",
            ),
            216.0,
            |ui| {
                segmented_pills(
                    ui,
                    &p,
                    &mut state.draft.language,
                    &[("简体中文", "zh", None), ("English", "en", None)],
                );
                i18n::set_lang_str(&state.draft.language);
            },
        );
    });

    card_group(ui, icons::PALETTE, tr("外观与显示", "Appearance & Display"), |ui| {
        control_row_w(
            ui,
            tr("主题模式", "Theme Mode"),
            tr(
                "浅色贴近 Win11 开始菜单观感，深色自动压暗所有窗口",
                "Light matches Windows 11 Fluent style; Dark dims all surfaces",
            ),
            246.0,
            |ui| {
                segmented_pills(
                    ui,
                    &p,
                    &mut state.draft.theme,
                    &[
                        (tr("跟随系统", "System"), "system", Some(icons::HALF)),
                        (tr("浅色", "Light"), "light", Some(icons::SUN)),
                        (tr("深色", "Dark"), "dark", Some(icons::MOON)),
                    ],
                );
            },
        );
        row_divider(ui);
        control_row(
            ui,
            tr("面板字号", "Panel Font Size"),
            tr(
                "单击数值框直接输入，或点 − / + 调整（11~20 px）",
                "Click to type or use − / + (11–20 px)",
            ),
            |ui| {
                number_box_f32(ui, &mut state.draft.panel_font_size, 11.0..=20.0, 0, 1.0, " px");
            },
        );
        row_divider(ui);
        toggle_row(
            ui,
            tr("启用剪贴板弹出与切换动画", "Enable Panel Pop-in & UI Animations"),
            tr(
                "弹出渐入上浮、分类滑块、行选中高亮与搜索框展开带 150ms 平滑过渡；静止零 CPU 占用",
                "Smooth 150ms pop-in, tab slider, hover & search reveal; zero CPU when idle",
            ),
            &mut state.draft.panel_animations,
        );
    });

    card_group(ui, icons::IMAGE, tr("主题色与剪贴板背景", "Accent & Clipboard Background"), |ui| {
        // 1. 主题强调色
        control_row_w(
            ui,
            tr("主题强调色", "Accent Color"),
            tr(
                "影响按钮、激活分类、选中指示条与开关的高亮主色",
                "Highlight color for buttons, active tabs, indicators, and toggles",
            ),
            274.0,
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if subtle_pill_button(
                        ui,
                        &p,
                        icons::UNDO,
                        tr("默认", "Default"),
                        tr("恢复默认主题蓝", "Restore default accent blue"),
                    )
                    .clicked()
                    {
                        state.draft.theme_accent.clear();
                    }
                    let mut rgb = clippin_core::config::parse_hex_rgb(&state.draft.theme_accent)
                        .unwrap_or([p.accent.r(), p.accent.g(), p.accent.b()]);
                    if egui::color_picker::color_edit_button_srgb(ui, &mut rgb).changed() {
                        state.draft.theme_accent = clippin_core::config::format_hex_rgb(rgb);
                    }
                    const ACCENT_PRESETS: [(&str, &str, [u8; 3]); 6] = [
                        ("经典蓝", "Classic Blue", [0x15, 0x5B, 0xD7]),
                        ("青碧", "Cyan", [0x08, 0x91, 0xB2]),
                        ("翡翠绿", "Emerald", [0x10, 0xB9, 0x81]),
                        ("琥珀橙", "Amber", [0xEA, 0x58, 0x0C]),
                        ("玫瑰红", "Rose", [0xE1, 0x1D, 0x48]),
                        ("靛紫", "Violet", [0x7C, 0x3A, 0xED]),
                    ];
                    for (zh, en, c) in ACCENT_PRESETS.iter().rev() {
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
                        if resp.on_hover_text(tr(zh, en)).clicked() {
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
            tr("剪贴板背景不透明度", "Clipboard Opacity"),
            tr(
                "仅作用于剪贴板弹出窗口（55%~100%，设置页保持清晰不透明）",
                "Applies only to the Clipboard popup (55%–100%; Settings stays opaque)",
            ),
            |ui| {
                number_box_u8(ui, &mut state.draft.panel_opacity, 55..=100, 5, " %");
            },
        );

        row_divider(ui);

        // 3. 剪贴板自定义纯色背景
        control_row_w(
            ui,
            tr("剪贴板纯色背景", "Solid Background Color"),
            tr(
                "自定义面板底色，系统会自动适配文字明暗保证清晰对比度",
                "Custom panel surface color with automatic contrast adaptation",
            ),
            274.0,
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if subtle_pill_button(
                        ui,
                        &p,
                        icons::UNDO,
                        tr("跟随主题", "Auto"),
                        tr("恢复浅色/深色默认底色", "Follow light/dark theme surface"),
                    )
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
                    const BG_PRESETS: [(&str, &str, [u8; 3]); 5] = [
                        ("纯白", "Pure White", [0xFF, 0xFF, 0xFF]),
                        ("冰雾灰", "Ice Mist", [0xF2, 0xF5, 0xFA]),
                        ("暖羊皮", "Warm Paper", [0xFA, 0xF6, 0xEE]),
                        ("夜海蓝", "Night Navy", [0x14, 0x1C, 0x2B]),
                        ("石墨黑", "Graphite", [0x18, 0x1A, 0x1F]),
                    ];
                    for (zh, en, c) in BG_PRESETS.iter().rev() {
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
                        if resp.on_hover_text(tr(zh, en)).clicked() {
                            state.draft.panel_bg_color = hex;
                        }
                    }
                });
            },
        );

        row_divider(ui);

        // 4. 剪贴板自定义图片背景
        ui.label(egui::RichText::new(tr("剪贴板自定义图片背景", "Custom Wallpaper Image")).color(p.text));
        ui.horizontal(|ui| {
            ui.add_sized(
                [(ui.available_width() - 176.0).max(120.0), 28.0],
                egui::TextEdit::singleline(&mut state.draft.panel_bg_image).hint_text(tr(
                    "未设置（点击右侧选择本地 PNG / JPG / BMP 图片）",
                    "Not set (click Browse to pick a local PNG / JPG / BMP)",
                )),
            );
            if subtle_pill_button(
                ui,
                &p,
                icons::IMAGE,
                tr("选择图片…", "Browse…"),
                tr("选取本地图片作为剪贴板壁纸", "Select a local image as clipboard wallpaper"),
            )
            .clicked()
            {
                if let Some(path) = pick_bg_image_file() {
                    state.draft.panel_bg_image = path.to_string_lossy().into_owned();
                }
            }
            if subtle_pill_button(
                ui,
                &p,
                icons::X_LG,
                tr("清除", "Clear"),
                tr("移除自定义图片背景", "Remove custom wallpaper"),
            )
            .clicked()
            {
                state.draft.panel_bg_image.clear();
            }
        });
        if !state.draft.panel_bg_image.trim().is_empty() {
            control_row(
                ui,
                tr("背景图显现度", "Wallpaper Visibility"),
                tr(
                    "自动叠加半透明磨砂遮罩保护文字清晰度（5%~85%，推荐 25%~40%）",
                    "Auto scrim keeps text legible (5%–85%, recommended 25%–40%)",
                ),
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

    card_group(ui, icons::POWER, tr("系统启动", "Startup"), |ui| {
        toggle_row(
            ui,
            tr("开机自动启动", "Launch at Windows Startup"),
            tr(
                "写入 HKCU\\...\\Run，仅静默拉起后台常驻服务，面板按热键再出现",
                "Adds HKCU\\...\\Run entry to silently start the background daemon",
            ),
            &mut state.draft.start_with_windows,
        );
        if autostart::is_enabled() != state.draft.start_with_windows {
            ui.label(
                egui::RichText::new(tr(
                    "注册表当前状态与此不一致，停手后将自动同步",
                    "Registry differs from this setting; will sync automatically",
                ))
                .small()
                .color(p.accent),
            );
        }
    });
}

// ---------------------------------------------------------------- 截图

fn capture(ui: &mut egui::Ui, state: &mut SettingsState) {
    let p = theme::current(ui);
    card_group(ui, icons::CROP, tr("截图行为", "Capture Behavior"), |ui| {
        toggle_row(
            ui,
            tr("截完自动复制到剪贴板", "Auto-copy to Clipboard"),
            tr(
                "按下确认或复制按钮时，将合成图像写入系统剪贴板",
                "Copy the annotated screenshot to clipboard on confirm",
            ),
            &mut state.draft.capture_to_clipboard,
        );
        row_divider(ui);
        toggle_row(
            ui,
            tr("截完自动存成文件", "Auto-save to File"),
            tr(
                "自动按「保存」页的目录与命名模板落盘（关闭时工具栏仍可手动保存）",
                "Automatically save using folder & template from the Save tab",
            ),
            &mut state.draft.capture_auto_save,
        );
        row_divider(ui);
        toggle_row(
            ui,
            tr("保存后弹出桌面通知", "Show Notification After Saving"),
            tr(
                "点击通知可直接定位并打开已保存的截图文件",
                "Display a notification when a screenshot is saved",
            ),
            &mut state.draft.notify_after_capture,
        );
        row_divider(ui);
        toggle_row(
            ui,
            tr("保存后将文件路径写入剪贴板", "Copy Saved File Path"),
            tr(
                "便于在终端或文档里直接粘贴本地图片路径",
                "Copy the saved image path to clipboard for quick pasting",
            ),
            &mut state.draft.copy_path_after_save,
        );
        row_divider(ui);
        toggle_row(
            ui,
            tr("截图时包含鼠标指针", "Include Mouse Cursor"),
            tr(
                "制作操作教程或问题反馈时连同当前光标一起捕获",
                "Include the mouse pointer in captured screenshots",
            ),
            &mut state.draft.include_cursor,
        );
        row_divider(ui);
        toggle_row(
            ui,
            tr(
                "允许同时开启多个截图窗口（重叠截图）",
                "Allow Multiple Capture Overlays",
            ),
            tr(
                "默认关闭：只允许一个截图层，防止误按热键重叠；开启后支持多次连续重叠截图",
                "Off by default to prevent accidental nested captures; turn on for layered captures",
            ),
            &mut state.draft.allow_multi_capture,
        );
    });

    card_group(
        ui,
        icons::PALETTE,
        tr("标注常驻快捷色板（5 色）", "Quick Color Palette (5 Colors)"),
        |ui| {
            hint(
                ui,
                tr(
                    "自定义截图二级工具栏中常驻显示的 5 枚快捷色块；更多颜色可在截图时点调色板图标展开拾色器。",
                    "Customize the 5 quick colors shown in the annotation bar; click the palette icon for full HSV picking.",
                ),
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
                                "{}{} {}",
                                tr("色", "#"),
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
                        tr("恢复默认色板", "Reset Palette"),
                        tr("还原出厂的红 / 橙 / 绿 / 蓝 / 灰 5 色", "Restore the 5 default colors"),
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
        },
    );

    card_group(
        ui,
        icons::TYPE,
        tr(
            "文字标注常用字体（读取本机已安装字体）",
            "Text Annotation Fonts (Installed System Fonts)",
        ),
        |ui| {
            hint(
                ui,
                tr(
                    "勾选或搜索本机已安装的字体加入常用列表，截图文字工具的下拉框将按此顺序显示。",
                    "Pick installed fonts for the screenshot text tool dropdown.",
                ),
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
                                        .on_hover_text(tr("前移", "Move left"))
                                        .clicked()
                                {
                                    move_left = Some(i);
                                }
                                if selected.len() > 1
                                    && ui
                                        .add(egui::Button::new("×").frame(false))
                                        .on_hover_text(tr("从常用字体中移除", "Remove font"))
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
                    egui::TextEdit::singleline(&mut state.font_filter).hint_text(if is_en() {
                        format!("Search {} installed fonts…", all_fonts.len())
                    } else {
                        format!("搜索本机 {} 种已安装字体…", all_fonts.len())
                    }),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if subtle_pill_button(
                        ui,
                        &p,
                        icons::UNDO,
                        tr("恢复默认字体", "Reset Fonts"),
                        tr("还原默认 5 种常用字体", "Restore the 5 default fonts"),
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

    card_group(ui, icons::HALF, tr("遮罩与画质", "Overlay & Image Quality"), |ui| {
        control_row(
            ui,
            tr("选区外遮罩浓度", "Outside Dimming Opacity"),
            tr(
                "0 = 不压暗，0.85 = 强烈聚焦（单击输入或点 − / + 调整）",
                "0 = clear, 0.85 = strong focus dimming",
            ),
            |ui| {
                number_box_f32(ui, &mut state.draft.overlay_dim, 0.0..=0.85, 2, 0.05, "");
            },
        );
        row_divider(ui);
        control_row(
            ui,
            tr("历史图片最长边上限", "Max Stored Image Side"),
            tr(
                "超出会降采样入库以节省内存；设为 0 表示保留原图分辨率",
                "Downscale images above this size in history; 0 keeps full resolution",
            ),
            |ui| {
                number_box_u32(ui, &mut state.draft.image_max_px, 0..=8192, 256, " px");
            },
        );
    });

    card_group(
        ui,
        icons::TOOLS,
        tr("工具栏功能顺序（支持拖拽排序）", "Toolbar Order (Drag to Reorder)"),
        |ui| {
            hint(
                ui,
                tr(
                    "按住左侧拖拽握把上下拖动即可调整截图工具栏顺序，右侧开关控制显示/隐藏（仍保留 ↑↓ 微调）。",
                    "Drag the handle on the left to reorder toolbar items; toggle switches to show/hide.",
                ),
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
    card_group(ui, icons::FOLDER_OPEN, tr("目录位置", "Folders"), |ui| {
        ui.label(egui::RichText::new(tr("默认截图保存目录", "Default Save Folder")).color(p.text));
        ui.horizontal(|ui| {
            ui.add_sized(
                [(ui.available_width() - 168.0).max(120.0), 28.0],
                egui::TextEdit::singleline(&mut state.draft.save_dir),
            );
            if subtle_pill_button(
                ui,
                &p,
                icons::FOLDER_OPEN,
                tr("选择…", "Browse…"),
                tr("调系统对话框选目录", "Choose save folder"),
            )
            .clicked()
            {
                let owner = shell::foreground_window();
                if let Some(dir) = shell::pick_folder(
                    owner,
                    tr("选择截图保存目录", "Select Screenshot Folder"),
                ) {
                    state.draft.save_dir = dir.to_string_lossy().into_owned();
                }
            }
            if subtle_pill_button(
                ui,
                &p,
                icons::FOLDER,
                tr("打开", "Open"),
                tr("在资源管理器里打开目录", "Open in File Explorer"),
            )
            .clicked()
            {
                let dir = state.draft.save_dir();
                let _ = std::fs::create_dir_all(&dir);
                let _ = shell::open_path(&dir);
            }
        });
        hint(
            ui,
            &format!(
                "{}{}",
                tr("支持自定义任意文件夹；当前落盘路径：", "Current save folder: "),
                state.draft.save_dir().display()
            ),
        );

        row_divider(ui);

        ui.label(egui::RichText::new(tr("收藏夹文件夹", "Favorites Folder")).color(p.text));
        ui.horizontal(|ui| {
            ui.add_sized(
                [(ui.available_width() - 168.0).max(120.0), 28.0],
                egui::TextEdit::singleline(&mut state.draft.collect_dir),
            );
            if subtle_pill_button(
                ui,
                &p,
                icons::FOLDER_OPEN,
                tr("选择…", "Browse…"),
                tr(
                    "截图工具栏「更多 → 存到收藏夹」落在这里",
                    "Destination for Toolbar → More → Save to Favorites",
                ),
            )
            .clicked()
            {
                let owner = shell::foreground_window();
                if let Some(dir) = shell::pick_folder(
                    owner,
                    tr("选择收藏夹文件夹", "Select Favorites Folder"),
                ) {
                    state.draft.collect_dir = dir.to_string_lossy().into_owned();
                }
            }
            if subtle_pill_button(
                ui,
                &p,
                icons::FOLDER,
                tr("打开", "Open"),
                tr("在资源管理器里打开目录", "Open in File Explorer"),
            )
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
                "{}{}",
                tr("一键收藏直接保存原图 PNG，不弹保存框。当前：", "Quick-saved as PNG without dialog. Current: "),
                state.draft.collect_dir().display()
            ),
        );
    });

    card_group(ui, icons::FILE_IMAGE, tr("命名与格式", "Naming & Format"), |ui| {
        control_row_w(
            ui,
            tr("文件名模板", "Filename Template"),
            tr("可用占位：{date} {time} {w} {h}", "Placeholders: {date} {time} {w} {h}"),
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
                "{}{}.{}",
                tr("预览文件名：", "Preview: "),
                state.draft.file_stem(1920, 1080),
                state.draft.image_ext()
            ),
        );

        row_divider(ui);

        control_row_w(
            ui,
            tr("默认图像格式", "Default Format"),
            tr(
                "普通截图推荐无损 PNG；长截图与照片可用 JPG 节省体积",
                "Lossless PNG for sharp UI; JPG for smaller long captures & photos",
            ),
            210.0,
            |ui| {
                segmented_pills(
                    ui,
                    &p,
                    &mut state.draft.image_format,
                    &[
                        (tr("PNG（无损）", "PNG (Lossless)"), "png", None),
                        (tr("JPG（轻量）", "JPG (Compact)"), "jpg", None),
                    ],
                );
            },
        );

        if state.draft.image_format.eq_ignore_ascii_case("jpg") {
            row_divider(ui);
            control_row(
                ui,
                tr("JPG 压缩质量", "JPG Quality"),
                tr("建议 88~92（单击输入或点 − / + 调整）", "Recommended 88–92"),
                |ui| {
                    number_box_u8(ui, &mut state.draft.jpg_quality, 10..=100, 2, " %");
                },
            );
        }
    });
}

// ---------------------------------------------------------------- 剪贴板

fn clipboard_page(ui: &mut egui::Ui, state: &mut SettingsState) {
    let p = theme::current(ui);
    card_group(ui, icons::IMAGE, tr("悬浮放大预览", "QuickLook Hover Preview"), |ui| {
        control_row_w(
            ui,
            tr("悬浮放大预览触发方式", "QuickLook Trigger"),
            tr(
                "支持高清放大图片与完整长文本，不抢焦点、不关闭剪贴板",
                "Zoom images or inspect full text without stealing focus",
            ),
            312.0,
            |ui| {
                segmented_pills(
                    ui,
                    &p,
                    &mut state.draft.preview_trigger,
                    &[
                        (tr("悬停+Alt", "Alt+Hover"), "alt", None),
                        (tr("Space 开关", "Space"), "space", None),
                        (tr("悬停自动", "Hover"), "hover", None),
                        (tr("关闭", "Off"), "off", None),
                    ],
                );
            },
        );
    });

    card_group(
        ui,
        icons::TOOLS,
        tr(
            "截图条目显示信息（拖拽排序 · 开启 2~3 项）",
            "Screenshot Item Fields (Drag to Reorder · 2–3 Enabled)",
        ),
        |ui| {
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
                                egui::RichText::new(tr(
                                    "按住左侧拖拽握把调整显示顺序，右侧开关控制显隐（前 2 项显示在标题，第 3 项显示在副标题）。",
                                    "Drag handles on the left to reorder; toggle switches on the right (first 2 in title, 3rd in subtitle).",
                                ))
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
                                    egui::RichText::new(if is_en() {
                                        format!("{} / 3", enabled.len())
                                    } else {
                                        format!("已选 {} / 3", enabled.len())
                                    })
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
                    "daily_seq" => (
                        tr("每日自动编号", "Daily Shot Number"),
                        tr(
                            "按每天截图顺序显示「截图1、截图2…」",
                            "Auto-numbered per day (Shot 1, Shot 2…)",
                        ),
                    ),
                    "time" => (
                        tr("截图时间", "Timestamp"),
                        tr("精确到秒（14:23:05 / 跨天含日期）", "Exact time to the second (14:23:05)"),
                    ),
                    "dims" => (
                        tr("分辨率尺寸", "Dimensions"),
                        tr("显示宽高像素（1,920×1,080）", "Width × height in pixels (1,920×1,080)"),
                    ),
                    "source" => (
                        tr("来源应用", "Source App"),
                        tr(
                            "记录截图时前景窗口名称（Chrome / 微信）",
                            "Foreground window app name (Chrome, etc.)",
                        ),
                    ),
                    "size" => (
                        tr("文件体积", "File Size"),
                        tr("显示图片占用大小（186 KB）", "Image byte size (186 KB)"),
                    ),
                    "ratio" => (
                        tr("画幅比例", "Aspect Ratio"),
                        tr("常见标准比例（16:9 / 4:3 / 1:1）", "Standard ratio (16:9 / 4:3 / 1:1)"),
                    ),
                    _ => (tr("未知字段", "Unknown"), ""),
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
                "daily_seq" => tr("截图3", "Shot 3"),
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
        sub_parts.push(tr("刚刚", "Just now"));
        let preview_sub = sub_parts.join(" · ");
        egui::Frame::new()
            .fill(p.bg)
            .stroke(egui::Stroke::new(1.0, p.line))
            .corner_radius(7)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(tr("预览", "Preview")).small().color(p.accent));
                    ui.label(icons::bold_text(&preview_title, 12.5, p.text));
                    ui.label(egui::RichText::new(format!("·  {preview_sub}")).small().color(p.weak));
                });
            });
    });

    card_group(ui, icons::DATABASE, tr("历史容量", "History Retention"), |ui| {
        control_row(
            ui,
            tr("最多保留条数", "Max History Items"),
            tr(
                "超出自动清理最早未置顶记录（置顶不受限制）",
                "Oldest unpinned items are pruned automatically (pinned items stay)",
            ),
            |ui| {
                number_box_usize(
                    ui,
                    &mut state.draft.max_items,
                    100..=20_000,
                    100,
                    tr(" 条", ""),
                );
            },
        );
        row_divider(ui);
        control_row(
            ui,
            tr("历史保留天数", "Retention Days"),
            tr(
                "超过该天数的未置顶记录自动清理",
                "Automatically remove unpinned items older than this",
            ),
            |ui| {
                number_box_i64(ui, &mut state.draft.max_days, 1..=3650, 5, tr(" 天", " d"));
            },
        );
        row_divider(ui);
        control_row(
            ui,
            tr("单条文本上限", "Max Text Size per Item"),
            tr(
                "防止巨型文本撑大数据库，超出截断保存",
                "Truncate oversized text entries to keep the database fast",
            ),
            |ui| {
                number_box_usize(ui, &mut state.draft.max_text_kb, 1..=4096, 32, " KB");
            },
        );
    });

    card_group(ui, icons::CHECK2, tr("采集与隐私保护", "Capture & Privacy"), |ui| {
        toggle_row(
            ui,
            tr("记录剪贴板图片", "Record Clipboard Images"),
            tr(
                "开启后自动生成缩略图并存入本地历史库",
                "Store copied images and thumbnails in local history",
            ),
            &mut state.draft.store_images,
        );
        row_divider(ui);
        toggle_row(
            ui,
            tr("表情包 / 收藏图自动压缩", "Auto-compress Saved Stickers"),
            tr(
                "收藏表情时自动等比缩小，加快发送与加载速度",
                "Downscale stickers when importing for faster sending",
            ),
            &mut state.draft.emoji_auto_compress,
        );
        if state.draft.emoji_auto_compress {
            control_row(
                ui,
                tr("表情包最长边", "Sticker Max Side"),
                tr(
                    "超过该像素自动等比缩放（单击输入或微调）",
                    "Resize larger stickers down to this pixel limit",
                ),
                |ui| {
                    number_box_u32(ui, &mut state.draft.emoji_max_px, 64..=1024, 32, " px");
                },
            );
        }
        row_divider(ui);
        toggle_row(
            ui,
            tr("自动跳过敏感令牌", "Skip Sensitive Tokens"),
            tr(
                "检测疑似 API Key / 私钥 / JWT 时跳过入库",
                "Automatically skip likely API keys, private keys, and JWTs",
            ),
            &mut state.draft.skip_sensitive,
        );
        row_divider(ui);
        toggle_row(
            ui,
            tr("严格隐私模式", "Strict Privacy Mode"),
            tr(
                "无法识别来源进程名时宁可不记录，适合密码管理器高频用户",
                "Skip recording whenever the source app cannot be identified",
            ),
            &mut state.draft.privacy_strict,
        );
        row_divider(ui);
        control_row_w(
            ui,
            tr("排除来源应用", "Excluded Apps"),
            tr(
                "逗号或分号分隔进程名（不区分大小写，可省略 .exe）",
                "Comma/semicolon-separated process names (case-insensitive)",
            ),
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
    card_group(ui, icons::CROP, tr("截图动作方案", "Capture Shortcut Profile"), |ui| {
        ui.horizontal_wrapped(|ui| {
            egui::Frame::new()
                .fill(p.sel)
                .stroke(egui::Stroke::new(1.0, p.accent.gamma_multiply(0.4)))
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "{}{}",
                            tr("当前方案：", "Current Profile: "),
                            scheme_label(&state.draft)
                        ))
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
                    tr("预览切换到快捷截图", "Preview Quick Capture"),
                    tr(
                        "先看变更列表与冲突，确认后才切换",
                        "Review key changes and conflicts before switching",
                    ),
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
                    tr("恢复原方案", "Restore Previous"),
                    tr(
                        "恢复切换前的按键绑定（包括你自定义过的键）",
                        "Restore previous key bindings including custom keys",
                    ),
                )
                .clicked()
            {
                match restore_scheme(&mut state.draft) {
                    Ok(id) => {
                        state.scheme_preview = None;
                        state.status = Some((
                            if is_en() {
                                format!("Restored {}", id.label())
                            } else {
                                format!("已恢复{}", id.label())
                            },
                            true,
                        ));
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
                            egui::RichText::new(format!(
                                "{}{conflict}",
                                tr("冲突：", "Conflict: ")
                            ))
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
                                tr("确认切换", "Confirm Switch"),
                                tr(
                                    "应用这份变更列表；原方案会保存供恢复",
                                    "Apply these bindings; previous profile is backed up",
                                ),
                            )
                            .clicked()
                        {
                            match apply_scheme_switch(&mut state.draft, plan.to) {
                                Ok(_) => {
                                    state.scheme_preview = None;
                                    state.status = Some((
                                        tr("已切换方案，正在生效", "Profile switched, applying…")
                                            .to_owned(),
                                        true,
                                    ));
                                    state.dirty_at = Some(Instant::now());
                                }
                                Err(err) => state.status = Some((err, false)),
                            }
                        }
                        if subtle_pill_button(
                            ui,
                            &p,
                            icons::X_LG,
                            tr("取消", "Cancel"),
                            tr("不应用这次切换", "Cancel profile switch"),
                        )
                        .clicked()
                        {
                            state.scheme_preview = None;
                        }
                    });
                });
        }
        hint(
            ui,
            tr(
                "切换前先列出变更与冲突；只改截图窗口内的动作键，不影响全局热键，确认后可一键还原。",
                "Shows all changes and conflicts first; only updates in-capture keys and keeps global hotkeys intact.",
            ),
        );
    });

    card_group(ui, icons::KEYBOARD, tr("全局热键", "Global Hotkeys"), |ui| {
        egui::Grid::new("hotkey-grid")
            .num_columns(3)
            .spacing([12.0, 10.0])
            .show(ui, |ui| {
                hotkey_row(ui, state, Rec::HotkeyPanel, tr("历史面板", "Clipboard Panel"), "Ctrl+Shift+V");
                hotkey_row(ui, state, Rec::HotkeyCapture, tr("区域截图", "Region Capture"), "Ctrl+Shift+A");
                hotkey_row(ui, state, Rec::HotkeySearch, tr("呼出并搜索", "Open & Search"), "Ctrl+Shift+F");
            });
        hint(
            ui,
            tr(
                "点「录制」后按下组合键即可，Esc 取消；也支持手输，冲突会实时提示。",
                "Click Record and press a shortcut (Esc to cancel), or type directly.",
            ),
        );
    });

    card_group(ui, icons::CLIPBOARD, tr("面板内快捷键", "Panel Shortcuts"), |ui| {
        egui::Grid::new("panel-binding-grid")
            .num_columns(3)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                key_row(ui, state, Rec::KeyPaste, tr("粘贴选中项", "Paste Selected"), "Enter");
                key_row(ui, state, Rec::KeyCopy, tr("只复制不粘贴", "Copy Only"), "Ctrl+C");
                key_row(ui, state, Rec::KeyPin, tr("置顶 / 取消置顶", "Pin / Unpin"), "Ctrl+P");
                key_row(ui, state, Rec::KeyDelete, tr("删除选中", "Delete Selected"), "Delete");
                key_row(ui, state, Rec::KeyClose, tr("关闭面板", "Close Panel"), "Esc");
            });
        hint(
            ui,
            tr(
                "支持单键（Enter / Delete / Esc）或组合键。方向键与 Tab 切换筛选为固定键。",
                "Supports single keys or combos. Arrow keys and Tab filter switching are built-in.",
            ),
        );
    });

    card_group(ui, icons::CROP, tr("截图工具内快捷键", "Capture Overlay Shortcuts"), |ui| {
        egui::Grid::new("overlay-keys")
            .num_columns(3)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                key_row(ui, state, Rec::ShotConfirm, tr("确认并复制", "Confirm & Copy"), "Enter");
                key_row(ui, state, Rec::ShotCopy, tr("只复制", "Copy"), "Ctrl+C");
                key_row(ui, state, Rec::ShotSave, tr("另存为（选择位置）", "Save As"), "Ctrl+S");
                key_row(
                    ui,
                    state,
                    Rec::ShotQuickSave,
                    tr("快速保存（已验证目录）", "Quick Save"),
                    tr("未绑定", "Unbound"),
                );
                key_row(ui, state, Rec::ShotPin, tr("贴图到屏幕", "Pin to Screen"), "Ctrl+T");
                key_row(ui, state, Rec::ShotScroll, tr("滚动长截图", "Scroll Capture"), "L");
                key_row(ui, state, Rec::ShotOcr, tr("识别文字（OCR）", "OCR Text"), "Shift+C");
                key_row(ui, state, Rec::ShotScreen, tr("当前屏 / 虚拟桌面", "Screen / All Monitors"), "Ctrl+A");
                key_row(ui, state, Rec::ShotUndo, tr("撤销", "Undo"), "Ctrl+Z");
                key_row(ui, state, Rec::ShotRedo, tr("重做", "Redo"), "Ctrl+Y");
                key_row(ui, state, Rec::ShotBack, tr("退回重选 / 返回", "Back / Reselect"), "Backspace");
                key_row(ui, state, Rec::ShotClose, tr("退出截图", "Exit Capture"), "Esc");
            });
        hint(
            ui,
            tr(
                "留空表示未绑定；截图窗口每次启动读取最新配置。",
                "Leave blank to unbind; overlay loads latest config on each launch.",
            ),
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
        let text = if recording {
            tr("按组合键…", "Press keys…")
        } else {
            tr("录制", "Record")
        };
        let tip = if recording {
            tr("正在录制，按下组合键；Esc 取消", "Recording shortcut; press Esc to cancel")
        } else {
            tr("点一下再按组合键，自动填写", "Click then press a shortcut")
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
                    egui::RichText::new(tr(
                        "没收到按键 · 可能被别的程序占着，也可以直接在框里改",
                        "No key received; may be grabbed by another app—you can also type it",
                    ))
                    .small()
                    .color(p.danger),
                );
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(300));
        } else if bad_format {
            ui.label(egui::RichText::new(tr("格式不对", "Invalid")).small().color(p.accent));
        } else if same {
            ui.label(
                egui::RichText::new(tr("和另一个热键重复", "Duplicate hotkey"))
                    .small()
                    .color(p.danger),
            );
        } else if let Some(reason) = conflict {
            ui.label(
                egui::RichText::new(format!("⚠ {reason}"))
                    .small()
                    .color(p.danger),
            )
            .on_hover_text(tr(
                "这个组合键已被其他程序注册，换一个，或先关掉占用它的程序",
                "Already registered by another app; choose another shortcut",
            ));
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
        let text = if recording {
            tr("按键…", "Press…")
        } else {
            tr("录制", "Record")
        };
        if subtle_pill_button(
            ui,
            &p,
            icons::RECORD,
            text,
            tr("点一下，然后按想用的键", "Click then press a key"),
        )
        .clicked()
        {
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
                    egui::RichText::new(tr(
                        "没收到按键 · 也可以直接在框里改",
                        "No key received; you can also type it",
                    ))
                    .small()
                    .color(p.danger),
                );
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(300));
        } else if bad {
            ui.label(egui::RichText::new(tr("认不出这个键", "Unknown key")).small().color(p.accent));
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
    card_group(ui, icons::FOLDER, tr("目录与日志", "Folders & Logs"), |ui| {
        ui.horizontal_wrapped(|ui| {
            if subtle_pill_button(
                ui,
                &p,
                icons::FOLDER_OPEN,
                tr("截图目录", "Screenshots"),
                tr("截图默认落在这里", "Default screenshot output folder"),
            )
            .clicked()
            {
                let dir = state.draft.save_dir();
                let _ = std::fs::create_dir_all(&dir);
                let _ = shell::open_path(&dir);
            }
            if subtle_pill_button(
                ui,
                &p,
                icons::DATABASE,
                tr("数据目录", "Data Folder"),
                tr("数据库、图片与日志", "Database, cached images, and logs"),
            )
            .clicked()
            {
                let _ = shell::open_path(&clippin_core::paths::data_dir());
            }
            if subtle_pill_button(
                ui,
                &p,
                icons::FILE_TEXT,
                tr("配置文件", "Config File"),
                "config.toml",
            )
            .clicked()
            {
                let _ = shell::open_path(&clippin_core::paths::config_path());
            }
            if subtle_pill_button(
                ui,
                &p,
                icons::INFO,
                tr("运行日志", "Runtime Log"),
                tr("查看 clippin.log 排查问题", "Open clippin.log for troubleshooting"),
            )
            .clicked()
            {
                let log = clippin_core::paths::log_path();
                if log.exists() {
                    let _ = shell::open_path(&log);
                } else {
                    state.status = Some((
                        tr("日志文件尚未生成", "Log file has not been created yet").to_owned(),
                        true,
                    ));
                }
            }
        });
        let mode_note = if clippin_core::paths::is_portable() {
            format!(
                "{}{}",
                tr(
                    "当前为便携模式（检测到 portable.txt），数据存放在：",
                    "Portable Mode (portable.txt found). Data folder: ",
                ),
                clippin_core::paths::data_dir().display()
            )
        } else {
            format!(
                "{}{}",
                tr(
                    "当前为标准模式；在程序目录放入空的 portable.txt 即可切换便携模式。当前数据目录：",
                    "Standard Mode. Place an empty portable.txt next to the exe for Portable Mode. Data folder: ",
                ),
                clippin_core::paths::data_dir().display()
            )
        };
        hint(ui, &mode_note);
    });

    card_group(ui, icons::SAVE, tr("配置备份与迁移", "Backup & Restore"), |ui| {
        ui.horizontal_wrapped(|ui| {
            if subtle_pill_button(
                ui,
                &p,
                icons::SAVE,
                tr("导出配置…", "Export Config…"),
                tr("把当前全部设置保存为 TOML 备份文件", "Save current settings to a TOML file"),
            )
            .clicked()
            {
                if let Some(path) = pick_config_file(true) {
                    match state.draft.export_to(&path) {
                        Ok(()) => {
                            state.status = Some((
                                format!("{}{}", tr("配置已导出到 ", "Config exported to "), path.display()),
                                true,
                            ))
                        }
                        Err(err) => {
                            state.status = Some((
                                format!("{}{err:#}", tr("导出失败：", "Export failed: ")),
                                false,
                            ))
                        }
                    }
                }
            }
            if subtle_pill_button(
                ui,
                &p,
                icons::FOLDER_OPEN,
                tr("导入配置…", "Import Config…"),
                tr(
                    "从 TOML 备份恢复设置并即时应用（先校验后生效）",
                    "Restore settings from a TOML backup (validated before applying)",
                ),
            )
            .clicked()
            {
                if let Some(path) = pick_config_file(false) {
                    match Config::import_from(&path) {
                        Ok(imported) => {
                            state.draft = imported;
                            i18n::set_lang_str(&state.draft.language);
                            state.probed.clear();
                            state.failed_draft = None;
                            state.dirty_at = Some(Instant::now());
                            state.status = Some((
                                tr("配置已导入，正在验证并应用…", "Config imported, applying…")
                                    .to_owned(),
                                true,
                            ));
                        }
                        Err(err) => {
                            state.status = Some((
                                format!("{}{err:#}", tr("导入失败：", "Import failed: ")),
                                false,
                            ))
                        }
                    }
                }
            }
        });
        hint(
            ui,
            tr(
                "导入前会校验所有热键与参数范围；若有冲突将自动拒绝并保留现有配置。",
                "All hotkeys and ranges are validated before import; conflicting files are rejected safely.",
            ),
        );
    });

    card_group(ui, icons::TOOLS, tr("维护动作", "Actions"), |ui| {
        ui.horizontal_wrapped(|ui| {
            if subtle_pill_button(
                ui,
                &p,
                icons::TRASH,
                tr("清空未收藏项", "Clear Unpinned"),
                tr("保留置顶项，其余删除", "Delete all unpinned clipboard items"),
            )
            .clicked()
            {
                let reply = clippin_core::ipc::call(&clippin_core::ipc::Request::ClearUnpinned);
                let ok = matches!(reply, Ok(clippin_core::ipc::Response::Ok));
                state.status = Some((
                    if ok {
                        tr("已清空未收藏项", "Cleared unpinned items").to_owned()
                    } else {
                        tr("清空失败：daemon 没在跑？", "Clear failed: daemon not running?").to_owned()
                    },
                    ok,
                ));
            }
            if subtle_pill_button(
                ui,
                &p,
                icons::RELOAD,
                tr("重载配置", "Reload Config"),
                tr("改完 config.toml 不想重启 daemon 时用", "Reload config.toml without restarting daemon"),
            )
            .clicked()
            {
                let _ = clippin_core::ipc::call(&clippin_core::ipc::Request::ReloadConfig);
                state.status = Some((
                    tr("已通知 daemon 重载", "Daemon reload requested").to_owned(),
                    true,
                ));
            }
        });
        hint(
            ui,
            tr(
                "改动自动落盘并同步重注册热键与开机自启，无需重启 daemon。",
                "Settings save automatically and update hotkeys & startup without restarting.",
            ),
        );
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
    let filter: Vec<u16> = tr(
        "TOML 配置文件 (*.toml)\0*.toml\0所有文件 (*.*)\0*.*\0",
        "TOML Config (*.toml)\0*.toml\0All Files (*.*)\0*.*\0",
    )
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
    let filter: Vec<u16> = tr(
        "图片文件 (*.png;*.jpg;*.jpeg;*.bmp)\0*.png;*.jpg;*.jpeg;*.bmp\0所有文件\0*.*\0",
        "Images (*.png;*.jpg;*.jpeg;*.bmp)\0*.png;*.jpg;*.jpeg;*.bmp\0All Files\0*.*\0",
    )
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
    let title: Vec<u16> = tr("选择剪贴板自定义背景图片", "Select Clipboard Wallpaper Image")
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
        ui.label(icons::bold_text(tr("剪贴板实时预览", "Live Clipboard Preview"), 13.0, p_ui.text));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let tag = if img_path.is_empty() {
                if is_en() {
                    format!("Opacity {}%", state.draft.panel_opacity)
                } else {
                    format!("窗口不透明度 {}%", state.draft.panel_opacity)
                }
            } else if is_en() {
                format!(
                    "Opacity {}% · Wallpaper {}%",
                    state.draft.panel_opacity, state.draft.panel_bg_image_opacity
                )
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
    for (i, name) in [
        tr("全部", "All"),
        tr("文本", "Text"),
        tr("图片", "Image"),
        tr("文件", "Files"),
    ]
    .iter()
    .enumerate()
    {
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
        tr("截图1 · 15:18:02", "Shot 1 · 15:18:02"),
        icons::bold_font(11.5),
        with_a(preview_p.text, win_alpha),
    );
    painter.text(
        egui::pos2(ico1.right() + 8.0, row1.center().y + 8.0),
        egui::Align2::LEFT_CENTER,
        tr("1,920×1,080 · PNG · 刚刚", "1,920×1,080 · PNG · Just now"),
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
        tr("项目设计规范与发布清单", "Design Spec & Release Checklist"),
        egui::FontId::proportional(11.5),
        with_a(preview_p.text, win_alpha),
    );
    painter.text(
        egui::pos2(ico2.right() + 8.0, row2.center().y + 8.0),
        egui::Align2::LEFT_CENTER,
        tr("文本 · 2 分钟前", "Text · 2m ago"),
        egui::FontId::proportional(9.5),
        with_a(preview_p.weak, win_alpha),
    );

    if !img_path.is_empty() && state.bg_preview_tex.as_ref().is_some_and(|(_, t)| t.is_none()) {
        ui.label(
            egui::RichText::new(tr(
                "⚠ 无法读取该背景图片，请确认文件存在且为 PNG / JPG / BMP 格式",
                "⚠ Cannot load wallpaper image; ensure the PNG / JPG / BMP file exists",
            ))
            .small()
            .color(p_ui.danger),
        );
    }
}

fn start_update_check() -> mpsc::Receiver<UpdateResult> {
    let (tx, rx) = mpsc::channel();
    let current = env!("CARGO_PKG_VERSION").to_owned();
    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let output = std::process::Command::new("curl.exe")
            .args([
                "-fsSL",
                "--max-time",
                "8",
                "-H",
                "User-Agent: ClipPin",
                "-H",
                "Accept: application/vnd.github+json",
                GITHUB_LATEST_API,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let result = match output {
            Ok(out) if out.status.success() => {
                let body = String::from_utf8_lossy(&out.stdout);
                match parse_release_json(&body) {
                    Some((tag, url)) => {
                        if is_newer_version(&current, &tag) {
                            UpdateResult::Available {
                                latest: tag,
                                url: if url.is_empty() {
                                    GITHUB_RELEASES_URL.to_owned()
                                } else {
                                    url
                                },
                            }
                        } else {
                            UpdateResult::UpToDate(tag)
                        }
                    }
                    None => UpdateResult::Error(
                        tr("未能解析版本信息", "Could not parse release info").to_owned(),
                    ),
                }
            }
            _ => UpdateResult::Error(
                tr(
                    "暂时无法连接 GitHub，请稍后重试或手动打开发布页",
                    "Could not reach GitHub; try again later or open Releases",
                )
                .to_owned(),
            ),
        };
        let _ = tx.send(result);
    });
    rx
}

fn json_string_field(body: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = body.find(&needle)? + needle.len();
    let rest = &body[start..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    let after = after.strip_prefix('"')?;
    let mut out = String::new();
    let mut escaped = false;
    for ch in after.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

fn parse_release_json(body: &str) -> Option<(String, String)> {
    let tag = json_string_field(body, "tag_name")?;
    let url = json_string_field(body, "html_url").unwrap_or_default();
    Some((tag, url))
}

fn parse_semver_tuple(raw: &str) -> Option<(u32, u32, u32)> {
    let clean = raw.trim().trim_start_matches(['v', 'V']);
    let main = clean.split('-').next().unwrap_or(clean);
    let mut it = main.split('.');
    let major = it.next()?.parse::<u32>().ok()?;
    let minor = it.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let patch = it.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    Some((major, minor, patch))
}

fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver_tuple(current), parse_semver_tuple(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

fn about(ui: &mut egui::Ui, state: &mut SettingsState) {
    // 轮询后台更新检查结果（不阻塞界面）
    if let UpdateState::Checking(rx) = &state.update_state {
        match rx.try_recv() {
            Ok(res) => state.update_state = UpdateState::Done(res),
            Err(mpsc::TryRecvError::Empty) => {
                ui.ctx().request_repaint_after(Duration::from_millis(120));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                state.update_state = UpdateState::Done(UpdateResult::Error(
                    tr("检查更新被中断", "Update check interrupted").to_owned(),
                ));
            }
        }
    }

    let p = theme::current(ui);
    card_group(ui, icons::CLIPBOARD, "ClipPin", |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(icons::bold_text("ClipPin", 17.0, p.text));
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
                        ui.label(
                            egui::RichText::new(tr("便携模式", "Portable"))
                                .small()
                                .color(p.weak),
                        );
                    });
            }
        });
        hint(
            ui,
            tr(
                "Windows 剪贴板历史管理与截图贴图二合一工具。",
                "Windows clipboard history, screenshot & pin utility.",
            ),
        );

        row_divider(ui);

        // 项目主页、检查更新、发行版本、问题反馈
        let checking = matches!(state.update_state, UpdateState::Checking(_));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
            if subtle_pill_button(
                ui,
                &p,
                icons::INFO,
                tr("GitHub 主页", "GitHub"),
                GITHUB_REPO_URL,
            )
            .clicked()
            {
                let _ = shell::open_url(GITHUB_REPO_URL);
            }
            if subtle_pill_button(
                ui,
                &p,
                icons::RELOAD,
                if checking {
                    tr("检查中…", "Checking…")
                } else {
                    tr("检查更新", "Check for Updates")
                },
                tr(
                    "连接 GitHub Releases 检查是否有新版本",
                    "Check GitHub Releases for a newer version",
                ),
            )
            .clicked()
                && !checking
            {
                state.update_state = UpdateState::Checking(start_update_check());
            }
            if subtle_pill_button(
                ui,
                &p,
                icons::FOLDER_OPEN,
                tr("发布页", "Releases"),
                GITHUB_RELEASES_URL,
            )
            .clicked()
            {
                let _ = shell::open_url(GITHUB_RELEASES_URL);
            }
            if subtle_pill_button(
                ui,
                &p,
                icons::FILE_TEXT,
                tr("问题反馈", "Issues"),
                GITHUB_ISSUES_URL,
            )
            .clicked()
            {
                let _ = shell::open_url(GITHUB_ISSUES_URL);
            }
        });

        match &state.update_state {
            UpdateState::Idle => {}
            UpdateState::Checking(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        egui::RichText::new(tr(
                            "正在检查 GitHub 最新版本…",
                            "Checking GitHub for the latest release…",
                        ))
                        .small()
                        .color(p.weak),
                    );
                });
            }
            UpdateState::Done(UpdateResult::UpToDate(tag)) => {
                ui.label(
                    egui::RichText::new(if is_en() {
                        format!("✓ You're up to date ({tag})")
                    } else {
                        format!("✓ 当前已是最新版本（{tag}）")
                    })
                    .small()
                    .color(egui::Color32::from_rgb(16, 124, 65)),
                );
            }
            UpdateState::Done(UpdateResult::Available { latest, url }) => {
                let dl_url = url.clone();
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(if is_en() {
                            format!("New version available: {latest}")
                        } else {
                            format!("发现新版本：{latest}")
                        })
                        .small()
                        .strong()
                        .color(p.accent),
                    );
                    if subtle_pill_button(
                        ui,
                        &p,
                        icons::SAVE,
                        tr("前往下载", "Download"),
                        &dl_url,
                    )
                    .clicked()
                    {
                        let _ = shell::open_url(&dl_url);
                    }
                });
            }
            UpdateState::Done(UpdateResult::Error(msg)) => {
                ui.label(egui::RichText::new(msg).small().color(p.danger));
            }
        }

        row_divider(ui);

        // 开源许可
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.label(icons::bold_text(tr("开源许可", "Open Source License"), 12.5, p.text));
            hint(
                ui,
                tr(
                    "本项目基于 Apache-2.0 许可协议开源（github.com/witlax/ClipPin）。",
                    "Licensed under the Apache-2.0 License (github.com/witlax/ClipPin).",
                ),
            );
            hint(
                ui,
                tr(
                    "图标：Microsoft Fluent System Icons（MIT） · 离线 OCR：RapidOCR / PaddleOCR（Apache-2.0）。",
                    "Icons: Microsoft Fluent System Icons (MIT) · Offline OCR: RapidOCR / PaddleOCR (Apache-2.0).",
                ),
            );
        });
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

    #[test]
    fn about_release_json_and_semver_comparison_work() {
        let json = r#"{"tag_name": "v0.7.0", "html_url": "https://github.com/witlax/ClipPin/releases/tag/v0.7.0"}"#;
        let (tag, url) = parse_release_json(json).expect("should parse release json");
        assert_eq!(tag, "v0.7.0");
        assert_eq!(url, "https://github.com/witlax/ClipPin/releases/tag/v0.7.0");
        assert!(is_newer_version("0.6.0", "v0.7.0"));
        assert!(is_newer_version("0.6.0", "v0.6.1"));
        assert!(!is_newer_version("0.6.0", "v0.6.0"));
        assert!(!is_newer_version("0.6.0", "v0.5.9"));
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
