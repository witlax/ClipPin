//! 设置页：左边一列导航，右边一块内容区，跟 PixPin 的路子一样——
//! 以后想加新的自定义项，往对应分区里塞一张卡片就行，不会把页面撑乱。
//!
//! 交互原则：**改了就生效**。没有保存按钮，改动停手 400ms 自动落盘，
//! 再通过 IPC 让 daemon 重新注册热键；热键格式不对或和别的程序冲突时不落盘，
//! 只在行内提示，避免把用户敲到一半的组合键写进配置。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use eframe::egui;
use myco_core::config::Config;
use myco_core::shot_actions::{self, BindingProfile, ProfileId, SwitchPlan};
use myco_core::{autostart, hotkey, shell};
use pickboard_ui_kit::{Role as UiRole, Theme as UiTheme};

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
}

impl SettingsState {
    pub fn new(config: &Config, rev: u64) -> Self {
        Self {
            draft: config.clone(),
            saved: config.clone(),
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
        }
    }
}

/// 保存按钮在 main 的底部操作条里，这里只管「导航 + 内容」。
pub fn show(ui: &mut egui::Ui, state: &mut SettingsState) {
    capture_hotkey(ui, state);
    let p = theme::current(ui);
    // 滑块默认只有 100px，和长标签放一行就缩成一个点
    ui.spacing_mut().slider_width = 200.0;

    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        // ------------------------------------------------------------ 左导航
        ui.allocate_ui_with_layout(
            egui::vec2(168.0, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                theme::card(&p, 10)
                    .inner_margin(egui::Margin::symmetric(8, 8))
                    .show(ui, |ui| {
                        let w = ui.available_width();
                        ui.vertical(|ui| {
                            ui.set_width(w.min(152.0));
                            ui.set_height(height - 24.0);
                            for tab in Tab::ALL {
                                if nav(ui, &p, tab, state.tab == tab) {
                                    state.tab = tab;
                                    state.recording = None;
                                }
                            }
                        });
                    });
            },
        );

        ui.add_space(10.0);

        // ------------------------------------------------------------ 右内容
        // 注意：horizontal 的上下文是「横排」，卡片内部必须显式竖排，
        // 否则每行都往右挤，整页只剩第一行可见。
        theme::card(&p, 10)
            .inner_margin(egui::Margin::symmetric(16, 12))
            .show(ui, |ui| {
                let w = ui.available_width();
                ui.vertical(|ui| {
                    ui.set_width(w);
                    ui.set_height(height - 24.0);
                    // 分区标题 + 本页恢复默认（只回滚这一页的字段，不动别的）
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(state.tab.label()).strong().size(15.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icons::text_button(
                                ui,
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
                    ui.add_space(2.0);
                    let line = ui.available_width();
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(line, 1.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 0.0, p.line);
                    ui.add_space(10.0);
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| match state.tab {
                            Tab::General => general(ui, state),
                            Tab::Capture => capture(ui, state),
                            Tab::Save => save_page(ui, state),
                            Tab::Clipboard => clipboard_page(ui, state),
                            Tab::Hotkey => hotkey_page(ui, state),
                            Tab::Maintenance => maintenance(ui, state),
                            Tab::About => about(ui),
                        });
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
        // 同一份改动上次应用失败：保持错误提示，等用户继续编辑后再试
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
            let merged = myco_core::config::from_toml(&toml).and_then(|snapshot| {
                let merged = myco_core::config::merge_patch(&snapshot, patch)?;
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
    match myco_core::ipc::call(&myco_core::ipc::Request::ApplyConfigPatch {
        base_rev: rev,
        patch: patch.to_owned(),
    }) {
        Ok(myco_core::ipc::Response::ConfigApplied { rev }) => ApplyReply::Applied(rev),
        Ok(myco_core::ipc::Response::ConfigSnapshot { rev, toml }) => {
            ApplyReply::Conflict { rev, toml }
        }
        Ok(myco_core::ipc::Response::Err(err)) => ApplyReply::Failed(err),
        Ok(other) => ApplyReply::Failed(format!("未预期响应: {other:?}")),
        Err(err) => ApplyReply::Failed(format!("daemon 未响应: {err}")),
    }
}

/// 计算字段补丁并提交；冲突时用快照合并后重试一次。
fn apply_patch_now(state: &mut SettingsState) {
    for _ in 0..2 {
        let patch = match myco_core::config::diff_patch(&state.saved, &state.draft) {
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

/// 全局热键冲突检测：只探测「和已生效的不一样」的那些，
/// 因为 daemon 自己正占着当前这两个键，直接探测会误报成被占用。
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
    // 改回原来那个键时，把残留的提示清掉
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
            state.draft.start_with_windows = d.start_with_windows;
        }
        Tab::Capture => {
            state.draft.capture_to_clipboard = d.capture_to_clipboard;
            state.draft.capture_auto_save = d.capture_auto_save;
            state.draft.notify_after_capture = d.notify_after_capture;
            state.draft.copy_path_after_save = d.copy_path_after_save;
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
            state.draft.panel_view = d.panel_view;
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

// ---------------------------------------------------------------- 导航项

fn nav(ui: &mut egui::Ui, p: &theme::Palette, tab: Tab, picked: bool) -> bool {
    let size = icons::current_size(ui);
    let fg = if picked { p.accent } else { p.text };
    let button = egui::Button::new(icons::colored_job(tab.icon(), tab.label(), size, fg))
        .fill(if picked {
            p.sel
        } else {
            egui::Color32::TRANSPARENT
        })
        .stroke(egui::Stroke::NONE)
        .min_size(egui::vec2(ui.available_width(), 32.0));
    ui.add(button).clicked()
}

// ---------------------------------------------------------------- 分区

fn section(ui: &mut egui::Ui, icon: char, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    let p = theme::current(ui);
    let size = icons::current_size(ui);
    ui.label(icons::colored_job(icon, title, size + 1.0, p.text));
    ui.add_space(6.0);
    add(ui);
    ui.add_space(12.0);
    let line = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(line, 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, p.line);
    ui.add_space(12.0);
}

fn hint(ui: &mut egui::Ui, text: &str) {
    let p = theme::current(ui);
    ui.label(egui::RichText::new(text).small().color(p.weak));
}

fn field(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(132.0, 24.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(label);
            },
        );
        add(ui);
    });
}

// ---------------------------------------------------------------- 通用

fn general(ui: &mut egui::Ui, state: &mut SettingsState) {
    section(ui, icons::PALETTE, "外观", |ui| {
        ui.horizontal(|ui| {
            let size = icons::current_size(ui);
            for (label, value, icon) in [
                ("跟随系统", "system", icons::HALF),
                ("浅色", "light", icons::SUN),
                ("深色", "dark", icons::MOON),
            ] {
                let picked = state.draft.theme.eq_ignore_ascii_case(value);
                if ui
                    .selectable_label(picked, icons::job(icon, label, size - 1.0))
                    .clicked()
                {
                    state.draft.theme = value.to_owned();
                }
            }
        });
        hint(
            ui,
            "浅色走 Win11 开始菜单那种灰，带一点点透明；深色同样压暗。",
        );

        ui.add_space(6.0);
        field(ui, "面板字号", |ui| {
            ui.add(
                egui::Slider::new(&mut state.draft.panel_font_size, 11.0..=20.0)
                    .fixed_decimals(0)
                    .suffix(" px"),
            );
        });
    });

    section(ui, icons::POWER, "启动", |ui| {
        ui.checkbox(
            &mut state.draft.start_with_windows,
            "开机自启（写 HKCU\\...\\Run）",
        );
        if autostart::is_enabled() != state.draft.start_with_windows {
            let p = theme::current(ui);
            ui.label(
                egui::RichText::new("注册表当前状态与此不一致，保存后会同步")
                    .small()
                    .color(p.accent),
            );
        }
        hint(ui, "开机自启只拉起后台 daemon，历史面板仍然按热键才出现。");
    });

    section(ui, icons::TRANSLATE, "界面语言", |ui| {
        ui.horizontal(|ui| {
            let _ = ui.selectable_label(true, "简体中文");
            ui.add_enabled(false, egui::Button::new("English"));
        });
        hint(ui, "多语言还在规划里，先把文案集中到一处再上。");
    });
}

// ---------------------------------------------------------------- 截图

fn capture(ui: &mut egui::Ui, state: &mut SettingsState) {
    section(ui, icons::CROP, "截图行为", |ui| {
        ui.columns(2, |cols| {
            cols[0].checkbox(
                &mut state.draft.capture_to_clipboard,
                "截完自动复制到剪贴板",
            );
            cols[1].checkbox(&mut state.draft.capture_auto_save, "截完自动存成文件");
        });
        ui.columns(2, |cols| {
            cols[0].checkbox(&mut state.draft.notify_after_capture, "保存后弹提示");
            cols[1].checkbox(
                &mut state.draft.copy_path_after_save,
                "保存后把路径写进剪贴板",
            );
        });
        ui.checkbox(&mut state.draft.include_cursor, "截图时包含鼠标指针");
        hint(
            ui,
            "提示点了能直接打开文件；关掉自动保存时，工具栏的保存按钮仍然可用。",
        );
    });

    section(ui, icons::TOOLS, "工具栏按钮", |ui| {
        hint(ui, "勾选要显示的按钮，用 ↑ ↓ 调整顺序；改动停手后自动生效。");
        // 用固定顺序的全量清单渲染；已启用的按用户顺序，未启用的补在后面。
        let enabled = state.draft.toolbar_items();
        let mut order = enabled.clone();
        for key in myco_core::config::TOOLBAR_ITEM_KEYS {
            if !order.iter().any(|k| k == key) {
                order.push(key.to_string());
            }
        }
        let mut changed: Option<Vec<String>> = None;
        egui::Grid::new("toolbar-items-grid")
            .num_columns(2)
            .spacing([8.0, 2.0])
            .show(ui, |ui| {
                for key in &order {
                    let on = enabled.iter().any(|k| k == key);
                    let mut flag = on;
                    let label = myco_core::config::toolbar_item_label(key);
                    let cb = ui.checkbox(&mut flag, label);
                    if cb.clicked() {
                        let mut next_enabled = enabled.clone();
                        if flag {
                            if !next_enabled.iter().any(|k| k == key) {
                                let default_pos = myco_core::config::TOOLBAR_ITEM_KEYS
                                    .iter()
                                    .position(|k| k == key)
                                    .unwrap_or(0);
                                let insert_at = next_enabled
                                    .iter()
                                    .position(|k| {
                                        myco_core::config::TOOLBAR_ITEM_KEYS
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
                    ui.horizontal(|ui| {
                        let enabled_idx = enabled.iter().position(|k| k == key);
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
                    });
                    ui.end_row();
                }
            });
        if let Some(order) = changed {
            state.draft.shot_toolbar_items = order.join(",");
        }
    });

    section(ui, icons::HALF, "选区遮罩", |ui| {
        field(ui, "遮罩浓度", |ui| {
            ui.add(
                egui::Slider::new(&mut state.draft.overlay_dim, 0.0..=0.85)
                    .fixed_decimals(2)
                    .show_value(true),
            );
        });
        hint(
            ui,
            "覆盖层把选区外压暗的程度：0 = 完全不压暗，0.85 = 几乎全黑。",
        );
    });

    section(ui, icons::IMAGE, "性能", |ui| {
        field(ui, "历史图片最长边", |ui| {
            ui.add(egui::DragValue::new(&mut state.draft.image_max_px).range(0..=8192));
            ui.label("px");
        });
        hint(
            ui,
            "超过就先降采样再入库；0 = 不限（省内存，但一张 4K 图能占 30MB）。",
        );
    });
}

// ---------------------------------------------------------------- 保存

fn save_page(ui: &mut egui::Ui, state: &mut SettingsState) {
    section(ui, icons::FOLDER_OPEN, "保存位置", |ui| {
        ui.horizontal(|ui| {
            ui.add_sized(
                [ui.available_width() - 176.0, 26.0],
                egui::TextEdit::singleline(&mut state.draft.save_dir)
                    .hint_text("留空 = 图片\\PickBoard"),
            );
            if icons::text_button(ui, icons::FOLDER_OPEN, "选择…", "调系统对话框选目录").clicked()
            {
                let owner = shell::foreground_window();
                if let Some(dir) = shell::pick_folder(owner, "选择截图保存目录") {
                    state.draft.save_dir = dir.to_string_lossy().into_owned();
                }
            }
            if icons::text_button(ui, icons::FOLDER, "打开", "在资源管理器里打开这个目录").clicked()
            {
                let dir = state.draft.save_dir();
                let _ = std::fs::create_dir_all(&dir);
                let _ = shell::open_path(&dir);
            }
        });
        hint(
            ui,
            &format!("实际路径：{}", state.draft.save_dir().display()),
        );
    });

    section(ui, icons::COLLECTION, "收藏夹文件夹", |ui| {
        ui.horizontal(|ui| {
            ui.add_sized(
                [ui.available_width() - 176.0, 26.0],
                egui::TextEdit::singleline(&mut state.draft.collect_dir)
                    .hint_text("留空 = 图片\\PickBoard\\收藏"),
            );
            if icons::text_button(
                ui,
                icons::FOLDER_OPEN,
                "选择…",
                "截图工具栏「★ → 存到收藏夹」落在这里",
            )
            .clicked()
            {
                let owner = shell::foreground_window();
                if let Some(dir) = shell::pick_folder(owner, "选择收藏夹文件夹") {
                    state.draft.collect_dir = dir.to_string_lossy().into_owned();
                }
            }
            if icons::text_button(ui, icons::FOLDER, "打开", "在资源管理器里打开这个目录").clicked()
            {
                let dir = state.draft.collect_dir();
                let _ = std::fs::create_dir_all(&dir);
                let _ = shell::open_path(&dir);
            }
        });
        hint(
            ui,
            &format!(
                "截图工具栏点 ★ → 「存到收藏夹」会直接落一张 PNG，不弹保存框。当前：{}",
                state.draft.collect_dir().display()
            ),
        );
    });

    section(ui, icons::TYPE, "文件名", |ui| {
        ui.horizontal(|ui| {
            ui.add_sized(
                [260.0, 26.0],
                egui::TextEdit::singleline(&mut state.draft.save_filename)
                    .hint_text("pickboard_{date}_{time}"),
            );
            hint(ui, "可用占位：{date} {time} {w} {h}");
        });
        hint(
            ui,
            &format!(
                "示例：{}.{}",
                state.draft.file_stem(1920, 1080),
                state.draft.image_ext()
            ),
        );
    });

    section(ui, icons::FILE_IMAGE, "格式", |ui| {
        ui.horizontal(|ui| {
            for (label, value) in [("PNG（无损）", "png"), ("JPG（体积小）", "jpg")] {
                let picked = state.draft.image_format.eq_ignore_ascii_case(value);
                if ui.selectable_label(picked, label).clicked() {
                    state.draft.image_format = value.to_owned();
                }
            }
            if state.draft.image_format.eq_ignore_ascii_case("jpg") {
                ui.label("质量");
                ui.add(egui::DragValue::new(&mut state.draft.jpg_quality).range(10..=100));
            }
        });
        hint(
            ui,
            "截图走 PNG 更稳；长截图和照片类用 JPG 质量 88~92 肉眼基本无差。",
        );
    });
}

// ---------------------------------------------------------------- 剪贴板

fn clipboard_page(ui: &mut egui::Ui, state: &mut SettingsState) {
    section(ui, icons::DATABASE, "历史容量", |ui| {
        field(ui, "保留条数", |ui| {
            ui.add(egui::DragValue::new(&mut state.draft.max_items).range(100..=20_000));
            hint(ui, "不含置顶项");
        });
        field(ui, "保留天数", |ui| {
            ui.add(egui::DragValue::new(&mut state.draft.max_days).range(1..=3650));
            hint(ui, "天");
        });
        field(ui, "单条文本上限", |ui| {
            ui.add(egui::DragValue::new(&mut state.draft.max_text_kb).range(1..=10_240));
            hint(ui, "KB，超出只截前一段");
        });
    });

    section(ui, icons::CHECK2, "采集规则", |ui| {
        ui.checkbox(
            &mut state.draft.emoji_auto_compress,
            "表情包 / 收藏图自动压缩",
        );
        ui.add_enabled(
            state.draft.emoji_auto_compress,
            egui::Slider::new(&mut state.draft.emoji_max_px, 64..=1024)
                .text("最长边")
                .suffix(" px"),
        );
        ui.checkbox(&mut state.draft.store_images, "把图片也存进历史");
        ui.checkbox(
            &mut state.draft.skip_sensitive,
            "跳过疑似密钥 / Token / JWT",
        );
        ui.checkbox(
            &mut state.draft.privacy_strict,
            "严格隐私模式（无法识别来源应用时不记录）",
        );
        ui.add_space(4.0);
        field(ui, "排除来源应用", |ui| {
            ui.add_sized(
                [300.0, 26.0],
                egui::TextEdit::singleline(&mut state.draft.exclude_apps)
                    .hint_text("KeePass.exe, 1Password.exe, Bitwarden.exe"),
            );
        });
        hint(
            ui,
            "逗号或分号分隔进程名（可省略 .exe，不区分大小写）。来自这些应用的复制内容不会入库，也不生成缩略图。",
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
    section(ui, icons::CROP, "截图动作方案", |ui| {
        ui.horizontal(|ui| {
            ui.label(format!("当前方案：{}", scheme_label(&state.draft)));
            let is_quick = ProfileId::parse(&state.draft.shot_profile) == Some(ProfileId::Quick);
            if !is_quick
                && icons::text_button(
                    ui,
                    icons::RELOAD,
                    "预览切换到快捷截图",
                    "先看变更列表与冲突，确认后才切换",
                )
                .clicked()
            {
                state.scheme_preview = Some(scheme_preview(&state.draft, ProfileId::Quick));
            }
            if !state.draft.shot_bindings_prev.is_empty()
                && icons::text_button(
                    ui,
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
                .corner_radius(7)
                .inner_margin(egui::Margin::symmetric(10, 8))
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
                    ui.horizontal(|ui| {
                        if !plan.blocked()
                            && icons::text_button(
                                ui,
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
                        if icons::text_button(ui, icons::X_LG, "取消", "不应用这次切换").clicked()
                        {
                            state.scheme_preview = None;
                        }
                    });
                });
        }
        hint(
            ui,
            "切换前先列出变更与冲突；只改截图窗口内的动作键，不会新增或改动全局热键。确认后可从「恢复原方案」一键还原。",
        );
    });

    section(ui, icons::KEYBOARD, "全局热键", |ui| {
        egui::Grid::new("hotkey-grid")
            .num_columns(3)
            .spacing([10.0, 10.0])
            .show(ui, |ui| {
                hotkey_row(ui, state, Rec::HotkeyPanel, "历史面板", "Ctrl+Shift+V");
                hotkey_row(ui, state, Rec::HotkeyCapture, "截图", "Ctrl+Shift+A");
                hotkey_row(ui, state, Rec::HotkeySearch, "呼出并搜索", "Ctrl+Shift+F");
            });
        hint(
            ui,
            "点「录制」后按下组合键即可，Esc 取消；也支持手输。改完立刻生效，被别的程序占着会当场提示。",
        );
    });

    section(ui, icons::CLIPBOARD, "面板内快捷键", |ui| {
        egui::Grid::new("panel-binding-grid")
            .num_columns(3)
            .spacing([10.0, 8.0])
            .show(ui, |ui| {
                key_row(ui, state, Rec::KeyPaste, "粘贴选中项", "Enter");
                key_row(ui, state, Rec::KeyCopy, "只复制不粘贴", "Ctrl+C");
                key_row(ui, state, Rec::KeyPin, "置顶 / 取消置顶", "Ctrl+P");
                key_row(ui, state, Rec::KeyDelete, "删除选中", "Delete");
                key_row(ui, state, Rec::KeyClose, "关闭面板", "Esc");
            });
        hint(
            ui,
            "可以只用一个键（Enter / Delete / Esc），也可以叠 Ctrl、Shift、Alt、Win。方向键与 Tab 切换筛选是固定的。",
        );
    });

    section(ui, icons::CROP, "截图工具内快捷键", |ui| {
        egui::Grid::new("overlay-keys")
            .num_columns(3)
            .spacing([10.0, 8.0])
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
            "以上是当前方案实际生效的绑定；留空表示未绑定。截图窗口每次开始都从配置读取，改完下一次截图生效。",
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
            [176.0, 26.0],
            egui::TextEdit::singleline(target)
                .hint_text(placeholder)
                .text_color(if bad_format { p.accent } else { p.text })
                .interactive(!recording),
        );
    }
    ui.horizontal(|ui| {
        let text = if recording {
            "按组合键…"
        } else {
            "录制"
        };
        let tip = if recording {
            "正在录制，按下组合键；Esc 取消"
        } else {
            "点一下再按组合键，自动填写"
        };
        if icons::text_button(ui, icons::RECORD, text, tip).clicked() {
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
            // 被别的程序占着的组合，keydown 根本到不了这个窗口，
            // 光转圈用户会以为卡死了，四秒后给句话。
            let waited = state
                .rec_start
                .map(|t| t.elapsed().as_secs_f32())
                .unwrap_or(0.0);
            if waited > 4.0 {
                ui.label(
                    egui::RichText::new("没收到按键 · 可能被别的程序占着，也可以直接在框里改")
                        .small()
                        .color(egui::Color32::from_rgb(176, 44, 44)),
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
                    .color(egui::Color32::from_rgb(176, 44, 44)),
            );
        } else if let Some(reason) = conflict {
            ui.label(
                egui::RichText::new(format!("⚠ {reason}"))
                    .small()
                    .color(egui::Color32::from_rgb(176, 44, 44)),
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
    // 截图动作可选绑定允许留空（未绑定）；其余键仍要求可解析。
    let optional = matches!(rec, Rec::ShotQuickSave | Rec::ShotOcr | Rec::ShotScreen);
    let bad = !(optional && spec.trim().is_empty()) && !hotkey::valid_loose(&spec);

    ui.label(label);
    {
        let target = field_mut(&mut state.draft, rec);
        ui.add_sized(
            [150.0, 26.0],
            egui::TextEdit::singleline(target)
                .hint_text(placeholder)
                .font(egui::TextStyle::Monospace)
                .text_color(if bad { p.accent } else { p.text })
                .interactive(!recording),
        );
    }
    ui.horizontal(|ui| {
        let text = if recording { "按键…" } else { "录制" };
        if icons::text_button(ui, icons::RECORD, text, "点一下，然后按想用的键").clicked()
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
                    egui::RichText::new("没收到按键 · 也可以直接在框里改")
                        .small()
                        .color(egui::Color32::from_rgb(176, 44, 44)),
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
    // 面板内快捷键允许单键，Esc 要当成「要绑的键」而不是取消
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
        // 新键要重新探一次
        state.dirty_at = Some(Instant::now());
    }
    // 录制时要持续收事件
    ui.ctx().request_repaint();
}

fn spec_from(mods: egui::Modifiers, key: &str, loose: bool) -> String {
    let mut parts: Vec<&str> = Vec::new();
    // egui 的 command 在 Windows/Linux 上就是 Ctrl，mac_cmd 才是 Win 键，
    // 两个都读会把「Ctrl+Alt+S」记成「Ctrl+Alt+Win+S」。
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
        // 全局热键必须有修饰键，否则会吃掉整个系统的字母键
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
    section(ui, icons::FOLDER, "目录", |ui| {
        ui.horizontal_wrapped(|ui| {
            if icons::text_button(ui, icons::FOLDER_OPEN, "截图目录", "截图默认落在这里").clicked()
            {
                let dir = state.draft.save_dir();
                let _ = std::fs::create_dir_all(&dir);
                let _ = shell::open_path(&dir);
            }
            if icons::text_button(ui, icons::DATABASE, "数据目录", "数据库、图片与日志").clicked()
            {
                let _ = shell::open_path(&myco_core::paths::data_dir());
            }
            if icons::text_button(ui, icons::FILE_TEXT, "配置文件", "config.toml").clicked() {
                let _ = shell::open_path(&myco_core::paths::config_path());
            }
            if icons::text_button(ui, icons::INFO, "运行日志", "查看 myco.log 排查问题").clicked()
            {
                let log = myco_core::paths::log_path();
                if log.exists() {
                    let _ = shell::open_path(&log);
                } else {
                    state.status = Some(("日志文件尚未生成".to_owned(), true));
                }
            }
        });
        let mode_note = if myco_core::paths::is_portable() {
            format!(
                "当前为便携模式（检测到 portable.txt），数据存放在：{}",
                myco_core::paths::data_dir().display()
            )
        } else {
            format!(
                "当前为标准模式；在程序目录放入空的 portable.txt 即可切换便携模式。当前数据目录：{}",
                myco_core::paths::data_dir().display()
            )
        };
        hint(ui, &mode_note);
    });

    section(ui, icons::SAVE, "配置备份与迁移", |ui| {
        ui.horizontal_wrapped(|ui| {
            if icons::text_button(
                ui,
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
            if icons::text_button(
                ui,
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

    section(ui, icons::TOOLS, "维护动作", |ui| {
        ui.horizontal_wrapped(|ui| {
            if icons::text_button(ui, icons::TRASH, "清空未收藏项", "保留置顶项，其余删除")
                .clicked()
            {
                let reply = myco_core::ipc::call(&myco_core::ipc::Request::ClearUnpinned);
                let ok = matches!(reply, Ok(myco_core::ipc::Response::Ok));
                state.status = Some((
                    if ok {
                        "已清空未收藏项".to_owned()
                    } else {
                        "清空失败：daemon 没在跑？".to_owned()
                    },
                    ok,
                ));
            }
            if icons::text_button(
                ui,
                icons::RELOAD,
                "重载配置",
                "改完 config.toml 不想重启 daemon 时用",
            )
            .clicked()
            {
                let _ = myco_core::ipc::call(&myco_core::ipc::Request::ReloadConfig);
                state.status = Some(("已通知 daemon 重载".to_owned(), true));
            }
        });
        hint(ui, "保存后热键立即重注册、开机自启同步，无需重启 daemon。");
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
        for (i, c) in "pickboard-config.toml"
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

fn about(ui: &mut egui::Ui) {
    let p = theme::current(ui);
    let size = icons::current_size(ui);
    section(ui, icons::CLIPBOARD, "PickBoard", |ui| {
        ui.label(icons::colored_job(
            icons::STARS,
            &format!("版本 {}", env!("CARGO_PKG_VERSION")),
            size,
            p.text,
        ));
        ui.add_space(4.0);
        hint(
            ui,
            "剪贴板管理 + 截图贴图二合一，Rust + Win32，常驻内存按 MB 算。",
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            hint(ui, "许可证 Apache-2.0");
            hint(ui, "·");
            hint(ui, "图标 PickBoard Icons（Apache-2.0）");
            if myco_core::paths::is_portable() {
                hint(ui, "·");
                hint(ui, "便携模式");
            }
        });
    });

    section(ui, icons::TOOLS, "技术栈", |ui| {
        for line in [
            "捕获与标注：Win32 + GDI，覆盖层自绘，零第三方 UI 依赖",
            "历史面板 / 设置页：egui + eframe（glow 后端）",
            "存储：SQLite（WAL）+ 内容指纹去重",
            "常驻：daemon 单进程，托盘 + 全局热键 + 命名管道 IPC",
        ] {
            hint(ui, line);
        }
    });
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod live_tests {
    use super::*;
    use myco_core::config::Config;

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
        let patch = myco_core::config::diff_patch(&s.saved, &s.draft).unwrap();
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
        let patch = myco_core::config::diff_patch(&s.saved, &s.draft).unwrap();
        // 另一窗口已把 theme 改成 dark 并把 rev 推到 9
        let mut server = Config::default();
        server.theme = "dark".to_owned();
        let toml = myco_core::config::config_to_toml(&server).unwrap();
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
        // 第三个全局键与面板热键重复（旧实现漏校验）
        c.search_hotkey = c.hotkey.clone();
        assert!(c.validate().is_err(), "搜索热键与面板热键重复必须拒绝");
        // 本地快捷键里的 Win 修饰键不能被静默忽略
        let mut c = Config::default();
        c.key_shot_pin = "Win+S".to_owned();
        assert!(myco_core::config::parse_combo(&c.key_shot_pin).is_none());
        assert!(c.validate().is_err());
        // 同一上下文内重复按键
        let mut c = Config::default();
        c.key_copy = c.key_paste.clone();
        assert!(c.validate().is_err());
        // 越界值
        let mut c = Config::default();
        c.jpg_quality = 250;
        assert!(c.validate().is_err());
    }
}

#[cfg(test)]
mod shot_bindings_tests {
    use super::*;
    use myco_core::config::Config;
    use myco_core::shot_actions::ShotAction;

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
        // 预览不改配置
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
        // 恢复原方案：自定义键 Ctrl+Alt+P 原样回来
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
        // 把全局截图热键改成和快捷方案的贴图 Ctrl+T 相同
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
        // 提示使用实际生效绑定
        assert!(lh.hint(ShotAction::Pin).contains("Ctrl+Alt+P"));
        assert!(qh.hint(ShotAction::Pin).contains("Ctrl+T"));
        assert!(lh.hint(ShotAction::QuickSave).contains("未绑定"));
        assert!(qh.hint(ShotAction::QuickSave).contains("Ctrl+Shift+S"));
        assert!(qh.hint(ShotAction::Ocr).contains("Shift+C"));
        assert!(lh.hint(ShotAction::ScrollCapture).contains("Ctrl+Shift+S"));
        assert_eq!(scheme_label(&legacy), "原版习惯");
        assert_eq!(scheme_label(&quick), "快捷截图");
        // 面板内快捷键与新可选字段互不影响
        assert!(quick.validate().is_ok());
    }
}
