//! 截图动作表、按键绑定方案与纯输入解析。
//!
//! 键盘、工具栏、鼠标、提示、设置录制器都查询这里：
//! - [`BindingProfile`] 是当前生效的绑定集合（原版 `legacy` / 快捷 `quick`）；
//! - [`resolve`] 按「弹层 → 输入法组合 → 文字编辑 → 滚动 → 拖拽 → 标注对象 →
//!   选区 → 待选」的优先级消费一个输入，每个输入只会得到一个结果；
//! - 切换方案前用 [`BindingProfile::plan_switch`] 给出变更列表与冲突，
//!   不触碰全局热键，不静默注册 `Ctrl+1` 之类的新全局键。

use crate::config::Config;
use crate::i18n::{is_en, tr};

/// 截图内的可执行动作（不是每个都有可绑定键，例如 CancelDraft 由层叠规则产生）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShotAction {
    Confirm,
    Copy,
    SaveAs,
    QuickSave,
    Pin,
    Ocr,
    ScrollCapture,
    Undo,
    Redo,
    Back,
    Close,
    Fullscreen,
    VirtualDesktop,
    Nudge,
    Resize,
    DeleteSelected,
    ToggleToolbar,
    WheelZoom,
    WheelWidth,
    DismissPopup,
    Ime,
    TextInput,
    CancelDraft,
    Deselect,
    ScrollStep,
    ExitScroll,
    None,
}

impl ShotAction {
    /// 参与方案切换/提示的绑定动作（顺序固定，便于展示变更列表）。
    pub const BINDABLE: [ShotAction; 12] = [
        ShotAction::Confirm,
        ShotAction::Copy,
        ShotAction::SaveAs,
        ShotAction::QuickSave,
        ShotAction::Pin,
        ShotAction::Ocr,
        ShotAction::ScrollCapture,
        ShotAction::Undo,
        ShotAction::Redo,
        ShotAction::Back,
        ShotAction::Close,
        ShotAction::Fullscreen,
    ];

    pub fn zh(self) -> &'static str {
        match self {
            ShotAction::Confirm => tr("确认", "Confirm"),
            ShotAction::Copy => tr("复制", "Copy"),
            ShotAction::SaveAs => tr("另存为", "Save As"),
            ShotAction::QuickSave => tr("快速保存", "Quick Save"),
            ShotAction::Pin => tr("贴图", "Pin"),
            ShotAction::Ocr => tr("识别文字", "OCR Text"),
            ShotAction::ScrollCapture => tr("长截图", "Scroll Capture"),
            ShotAction::Undo => tr("撤销", "Undo"),
            ShotAction::Redo => tr("重做", "Redo"),
            ShotAction::Back => tr("返回", "Back"),
            ShotAction::Close => tr("关闭", "Close"),
            ShotAction::Fullscreen => tr("当前屏截图", "Current Screen"),
            ShotAction::VirtualDesktop => tr("虚拟桌面", "All Screens"),
            ShotAction::Nudge => tr("移动选区", "Move Selection"),
            ShotAction::Resize => tr("调整选区", "Resize Selection"),
            ShotAction::DeleteSelected => tr("删除选中标注", "Delete Selected"),
            ShotAction::ToggleToolbar => tr("显示/隐藏工具栏", "Toggle Toolbar"),
            ShotAction::WheelZoom => tr("缩放选区", "Resize Selection"),
            ShotAction::WheelWidth => tr("调整粗细", "Adjust Width"),
            ShotAction::DismissPopup => tr("收起弹层", "Dismiss Popup"),
            ShotAction::Ime => tr("输入法候选", "IME Compose"),
            ShotAction::TextInput => tr("文字输入", "Text Input"),
            ShotAction::CancelDraft => tr("取消草稿", "Cancel Draft"),
            ShotAction::Deselect => tr("取消选中", "Deselect"),
            ShotAction::ScrollStep => tr("滚动长截图", "Scroll Capture"),
            ShotAction::ExitScroll => tr("退出滚动模式", "Exit Scroll Mode"),
            ShotAction::None => "",
        }
    }

    /// 按键自动重复时允许连续执行的动作（其余一次性动作在长按时忽略）。
    pub fn repeatable(self) -> bool {
        matches!(
            self,
            ShotAction::Nudge
                | ShotAction::Resize
                | ShotAction::WheelZoom
                | ShotAction::WheelWidth
                | ShotAction::ScrollStep
        )
    }

    fn key_name(self) -> &'static str {
        match self {
            ShotAction::Confirm => "confirm",
            ShotAction::Copy => "copy",
            ShotAction::SaveAs => "save_as",
            ShotAction::QuickSave => "quick_save",
            ShotAction::Pin => "pin",
            ShotAction::Ocr => "ocr",
            ShotAction::ScrollCapture => "scroll_capture",
            ShotAction::Undo => "undo",
            ShotAction::Redo => "redo",
            ShotAction::Back => "back",
            ShotAction::Close => "close",
            ShotAction::Fullscreen => "fullscreen",
            _ => "",
        }
    }

    fn from_key_name(name: &str) -> Option<ShotAction> {
        ShotAction::BINDABLE
            .iter()
            .copied()
            .find(|a| a.key_name() == name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileId {
    Legacy,
    Quick,
}

impl ProfileId {
    pub fn as_str(self) -> &'static str {
        match self {
            ProfileId::Legacy => "legacy",
            ProfileId::Quick => "quick",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ProfileId::Legacy => tr("原版习惯", "Classic"),
            ProfileId::Quick => tr("快捷截图", "Quick Capture"),
        }
    }

    pub fn parse(s: &str) -> Option<ProfileId> {
        match s.trim().to_ascii_lowercase().as_str() {
            "legacy" => Some(ProfileId::Legacy),
            "quick" => Some(ProfileId::Quick),
            _ => None,
        }
    }
}

/// 规范化后的按键：修饰键顺序固定，键名大小写统一。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: String,
}

impl Chord {
    pub fn canonical(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_owned());
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        parts.push(self.key.clone());
        parts.join("+")
    }
}

fn key_name_of(raw: &str) -> Option<String> {
    let low = raw.to_ascii_lowercase();
    let name = match low.as_str() {
        "escape" | "esc" => "Esc".to_owned(),
        "return" | "enter" => "Enter".to_owned(),
        "tab" => "Tab".to_owned(),
        "space" | "spacebar" => "Space".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "delete" | "del" => "Delete".to_owned(),
        "insert" | "ins" => "Insert".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "pageup" | "pgup" => "PageUp".to_owned(),
        "pagedown" | "pgdn" => "PageDown".to_owned(),
        "left" | "right" | "up" | "down" => {
            let mut c = low.chars();
            let first = c.next()?.to_ascii_uppercase();
            format!("{first}{}", c.as_str())
        }
        "bracketleft" | "[" => "[".to_owned(),
        "bracketright" | "]" => "]".to_owned(),
        other => {
            if other.len() == 1 {
                let c = other.chars().next()?.to_ascii_uppercase();
                if c.is_ascii_alphanumeric() {
                    c.to_string()
                } else {
                    return None;
                }
            } else {
                let n = other
                    .strip_prefix('f')
                    .and_then(|n| n.parse::<u32>().ok())?;
                if (1..=12).contains(&n) {
                    format!("F{n}")
                } else {
                    return None;
                }
            }
        }
    };
    Some(name)
}

/// 解析 `Ctrl+Shift+S` / `L` / `Enter` 这类写法；Win 修饰键不接受。
pub fn parse_chord(spec: &str) -> Option<Chord> {
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut key: Option<String> = None;
    for part in spec.split('+').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "alt" => alt = true,
            "shift" => shift = true,
            "win" | "meta" | "super" | "cmd" => return None,
            _ => {
                if key.is_some() {
                    return None;
                }
                key = Some(key_name_of(part)?);
            }
        }
    }
    Some(Chord {
        ctrl,
        alt,
        shift,
        key: key?,
    })
}

pub fn canonical_chord(spec: &str) -> Option<String> {
    parse_chord(spec).map(|c| c.canonical())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingProfile {
    pub id: ProfileId,
    /// 每个可绑定动作一条；空字符串表示未绑定。
    bindings: Vec<(ShotAction, String)>,
    /// 快捷方案的附加手势：中键贴图、空白双击复制。
    pub middle_pin: bool,
    pub double_click_copy: bool,
}

impl BindingProfile {
    pub fn from_config(cfg: &Config) -> BindingProfile {
        let id = ProfileId::parse(&cfg.shot_profile).unwrap_or(ProfileId::Legacy);
        let mut profile = Self {
            id,
            bindings: Vec::new(),
            middle_pin: id == ProfileId::Quick,
            double_click_copy: id == ProfileId::Quick,
        };
        let pairs = [
            (ShotAction::Confirm, &cfg.key_shot_confirm),
            (ShotAction::Copy, &cfg.key_shot_copy),
            (ShotAction::SaveAs, &cfg.key_shot_save),
            (ShotAction::QuickSave, &cfg.key_shot_quick_save),
            (ShotAction::Pin, &cfg.key_shot_pin),
            (ShotAction::Ocr, &cfg.key_shot_ocr),
            (ShotAction::ScrollCapture, &cfg.key_shot_scroll),
            (ShotAction::Undo, &cfg.key_shot_undo),
            (ShotAction::Redo, &cfg.key_shot_redo),
            (ShotAction::Back, &cfg.key_shot_back),
            (ShotAction::Close, &cfg.key_shot_close),
            (ShotAction::Fullscreen, &cfg.key_shot_screen),
        ];
        for (action, spec) in pairs {
            let normalized = canonical_chord(spec).unwrap_or_else(|| spec.trim().to_owned());
            profile.bindings.push((action, normalized));
        }
        profile
    }

    pub fn quick() -> BindingProfile {
        BindingProfile::from_config(&Config::default())
    }

    pub fn legacy() -> BindingProfile {
        BindingProfile::from_config(&Config::legacy_default())
    }

    pub fn for_profile(id: ProfileId) -> BindingProfile {
        match id {
            ProfileId::Legacy => {
                let mut p = BindingProfile::legacy();
                p.middle_pin = false;
                p.double_click_copy = false;
                p
            }
            ProfileId::Quick => {
                let mut p = BindingProfile::quick();
                p.middle_pin = true;
                p.double_click_copy = true;
                p
            }
        }
    }

    pub fn binding(&self, action: ShotAction) -> Option<&str> {
        self.bindings
            .iter()
            .find(|(a, _)| *a == action)
            .map(|(_, s)| s.as_str())
            .filter(|s| !s.is_empty())
    }

    pub fn raw_binding(&self, action: ShotAction) -> &str {
        self.bindings
            .iter()
            .find(|(a, _)| *a == action)
            .map(|(_, s)| s.as_str())
            .unwrap_or("")
    }

    pub fn set_binding(&mut self, action: ShotAction, spec: &str) {
        let normalized = if spec.trim().is_empty() {
            String::new()
        } else {
            canonical_chord(spec).unwrap_or_else(|| spec.trim().to_owned())
        };
        if let Some(entry) = self.bindings.iter_mut().find(|(a, _)| *a == action) {
            entry.1 = normalized;
        } else {
            self.bindings.push((action, normalized));
        }
    }

    pub fn action_for_chord(&self, chord: &Chord) -> Option<ShotAction> {
        let canonical = chord.canonical();
        self.bindings
            .iter()
            .find(|(_a, spec)| {
                !spec.is_empty() && canonical_chord(spec).as_deref() == Some(&canonical)
            })
            .map(|(a, _)| *a)
    }

    /// 同一方案内的重复绑定（规范化后相同视为冲突）。
    pub fn conflicts(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen: Vec<(String, ShotAction)> = Vec::new();
        for (action, spec) in &self.bindings {
            if spec.trim().is_empty() {
                continue;
            }
            let canon = canonical_chord(spec).unwrap_or_else(|| spec.clone());
            if let Some((_, prev)) = seen.iter().find(|(c, _)| *c == canon) {
                if is_en() {
                    out.push(format!("{} and {} are both bound to {canon}", prev.zh(), action.zh()));
                } else {
                    out.push(format!("{} 与 {} 都绑定到 {canon}", prev.zh(), action.zh()));
                }
            } else {
                seen.push((canon, *action));
            }
        }
        out
    }

    fn conflicts_with_globals(&self, globals: &[String]) -> Vec<String> {
        let mut out = self.conflicts();
        let global_canon: Vec<String> = globals.iter().filter_map(|g| canonical_chord(g)).collect();
        for (action, spec) in &self.bindings {
            if spec.trim().is_empty() {
                continue;
            }
            if let Some(canon) = canonical_chord(spec) {
                if global_canon.contains(&canon) {
                    if is_en() {
                        out.push(format!("{} ({canon}) conflicts with a global hotkey", action.zh()));
                    } else {
                        out.push(format!("{} 的 {canon} 与全局热键冲突", action.zh()));
                    }
                }
                // 不静默注册新的全局键：Ctrl+1..9 等保留给面板/其他功能。
                if let Some(chord) = parse_chord(spec) {
                    if chord.ctrl && !chord.alt && !chord.shift && chord.key.len() == 1 {
                        if let Some(c) = chord.key.chars().next() {
                            if c.is_ascii_digit() {
                                if is_en() {
                                    out.push(format!(
                                        "{} uses reserved shortcut {}",
                                        action.zh(),
                                        chord.canonical()
                                    ));
                                } else {
                                    out.push(format!(
                                        "{} 使用了保留组合 {}，不能作为全局快捷键静默注册",
                                        action.zh(),
                                        chord.canonical()
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// 提示文本：动作中文名 + 当前实际生效的绑定（与 `resolve` 同一份数据）。
    pub fn hint(&self, action: ShotAction) -> String {
        let mut keys = Vec::new();
        if let Some(spec) = self.binding(action) {
            keys.push(spec.to_owned());
        }
        match action {
            ShotAction::Copy => {
                if !keys.iter().any(|k| k.eq_ignore_ascii_case("Enter")) {
                    keys.push("Enter".to_owned());
                }
                if self.double_click_copy {
                    keys.push(tr("双击选区空白", "Double-click").to_owned());
                }
            }
            ShotAction::Pin if self.middle_pin => keys.push(tr("中键", "Middle Click").to_owned()),
            ShotAction::Fullscreen => {
                if let Some(spec) = self.binding(action) {
                    if is_en() {
                        keys.push(format!("{spec} (press again for all screens)"));
                    } else {
                        keys.push(format!("{spec}（再按选虚拟桌面）"));
                    }
                }
            }
            _ => {}
        }
        let body = if keys.is_empty() {
            tr("未绑定", "Unbound").to_owned()
        } else {
            keys.join(" / ")
        };
        format!("{}  {body}", action.zh())
    }

    /// 提示里的第一个键必须就是 resolve 会命中的键（测试用于同步校验）。
    pub fn all_hints(&self) -> Vec<(ShotAction, String)> {
        ShotAction::BINDABLE
            .iter()
            .copied()
            .map(|a| (a, self.hint(a)))
            .collect()
    }

    /// 切换方案的预览：变更列表 + 冲突；冲突非空时 `apply` 不会生效。
    pub fn plan_switch(&self, to: ProfileId, global_hotkeys: &[String]) -> SwitchPlan {
        let next = BindingProfile::for_profile(to);
        let conflicts = next.conflicts_with_globals(global_hotkeys);
        let mut changes = Vec::new();
        for action in ShotAction::BINDABLE {
            let from = self.raw_binding(action).to_owned();
            let to_key = next.raw_binding(action).to_owned();
            let same = match (canonical_chord(&from), canonical_chord(&to_key)) {
                (Some(a), Some(b)) => a == b,
                _ => from == to_key,
            };
            if !same {
                changes.push(BindingChange {
                    action,
                    from,
                    to: to_key,
                });
            }
        }
        SwitchPlan {
            from: self.id,
            to,
            changes,
            conflicts,
            next,
        }
    }

    pub fn to_backup_string(&self) -> String {
        let mut parts = vec![format!("profile={}", self.id.as_str())];
        for (action, spec) in &self.bindings {
            let name = action.key_name();
            if !name.is_empty() {
                parts.push(format!("{name}={spec}"));
            }
        }
        parts.join(";")
    }

    pub fn from_backup_string(text: &str) -> Option<BindingProfile> {
        let mut id = None;
        let mut profile = BindingProfile {
            id: ProfileId::Legacy,
            bindings: Vec::new(),
            middle_pin: false,
            double_click_copy: false,
        };
        for part in text.split(';').map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let (key, value) = part.split_once('=')?;
            if key == "profile" {
                id = Some(ProfileId::parse(value)?);
            } else if let Some(action) = ShotAction::from_key_name(key) {
                profile.bindings.push((action, value.to_owned()));
            }
        }
        let id = id?;
        profile.id = id;
        profile.middle_pin = id == ProfileId::Quick;
        profile.double_click_copy = id == ProfileId::Quick;
        // 补齐缺失的动作，避免旧备份缺项时丢绑定。
        for action in ShotAction::BINDABLE {
            if !profile.bindings.iter().any(|(a, _)| *a == action) {
                profile.bindings.push((action, String::new()));
            }
        }
        Some(profile)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingChange {
    pub action: ShotAction,
    /// 空字符串 = 未绑定。
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone)]
pub struct SwitchPlan {
    pub from: ProfileId,
    pub to: ProfileId,
    pub changes: Vec<BindingChange>,
    pub conflicts: Vec<String>,
    pub next: BindingProfile,
}

impl SwitchPlan {
    pub fn blocked(&self) -> bool {
        !self.conflicts.is_empty()
    }

    pub fn apply(&self, current: &BindingProfile) -> BindingProfile {
        if self.blocked() {
            current.clone()
        } else {
            self.next.clone()
        }
    }

    /// 替换到配置的字段（只动截图绑定与方案名，不碰全局热键）。
    pub fn describe_changes(&self) -> String {
        if self.changes.is_empty() {
            return tr("方案一致，没有需要变更的绑定", "No binding changes needed").to_owned();
        }
        let unbound = tr("未绑定", "Unbound");
        let sep = if is_en() { ": " } else { "：" };
        self.changes
            .iter()
            .map(|c| {
                let from = if c.from.is_empty() { unbound } else { &c.from };
                let to = if c.to.is_empty() { unbound } else { &c.to };
                format!("{}{sep}{from} → {to}", c.action.zh())
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// 把方案写回配置字段（不修改全局热键 hotkey / capture_hotkey / search_hotkey）。
pub fn apply_profile_to_config(profile: &BindingProfile, cfg: &mut Config) {
    cfg.shot_profile = profile.id.as_str().to_owned();
    cfg.key_shot_confirm = profile.raw_binding(ShotAction::Confirm).to_owned();
    cfg.key_shot_copy = profile.raw_binding(ShotAction::Copy).to_owned();
    cfg.key_shot_save = profile.raw_binding(ShotAction::SaveAs).to_owned();
    cfg.key_shot_quick_save = profile.raw_binding(ShotAction::QuickSave).to_owned();
    cfg.key_shot_pin = profile.raw_binding(ShotAction::Pin).to_owned();
    cfg.key_shot_ocr = profile.raw_binding(ShotAction::Ocr).to_owned();
    cfg.key_shot_scroll = profile.raw_binding(ShotAction::ScrollCapture).to_owned();
    cfg.key_shot_undo = profile.raw_binding(ShotAction::Undo).to_owned();
    cfg.key_shot_redo = profile.raw_binding(ShotAction::Redo).to_owned();
    cfg.key_shot_back = profile.raw_binding(ShotAction::Back).to_owned();
    cfg.key_shot_close = profile.raw_binding(ShotAction::Close).to_owned();
    cfg.key_shot_screen = profile.raw_binding(ShotAction::Fullscreen).to_owned();
}

/// 当前生效的全局热键列表（用于切换方案的冲突检查）。
pub fn global_hotkeys(cfg: &Config) -> Vec<String> {
    vec![
        cfg.hotkey.clone(),
        cfg.capture_hotkey.clone(),
        cfg.search_hotkey.clone(),
    ]
}

/// 切换并保存原绑定到 `shot_bindings_prev`；被冲突阻止时返回 false 且不改配置。
pub fn switch_in_config(cfg: &mut Config, to: ProfileId) -> bool {
    let current = BindingProfile::from_config(cfg);
    let plan = current.plan_switch(to, &global_hotkeys(cfg));
    if plan.blocked() {
        return false;
    }
    let next = plan.apply(&current);
    let backup = current.to_backup_string();
    apply_profile_to_config(&next, cfg);
    cfg.shot_bindings_prev = backup;
    true
}

/// 恢复切换前的绑定（含自定义键）；没有备份时返回 None。
pub fn restore_in_config(cfg: &mut Config) -> Option<ProfileId> {
    let prev = BindingProfile::from_backup_string(&cfg.shot_bindings_prev)?;
    apply_profile_to_config(&prev, cfg);
    cfg.shot_bindings_prev.clear();
    Some(prev.id)
}

// ---------------------------------------------------------------- 输入解析

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotPhase {
    Selecting,
    Annotating,
    Scrolling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Move,
    Shape,
    Brush,
    Text,
    Number,
    Picker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputContext {
    pub phase: ShotPhase,
    pub popup_open: bool,
    pub ime_composing: bool,
    pub text_editing: bool,
    pub dragging: bool,
    pub selected_object: bool,
    /// Selecting 阶段已按下但尚未形成选区（待选）。
    pub pending_selection: bool,
    pub tool: ToolKind,
    /// 0 = 尚未按当前屏键，1 = 已选当前屏，2 = 已切到虚拟桌面。
    pub screen_stage: u8,
    pub space_held: bool,
    pub toolbar_open: bool,
}

impl Default for InputContext {
    fn default() -> Self {
        Self {
            phase: ShotPhase::Selecting,
            popup_open: false,
            ime_composing: false,
            text_editing: false,
            dragging: false,
            selected_object: false,
            pending_selection: false,
            tool: ToolKind::Move,
            screen_stage: 0,
            space_held: false,
            toolbar_open: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    Key { spec: String, repeat: bool },
    DoubleClick { blank_area: bool },
    MiddleClick,
    RightClick,
    Wheel { delta: i32 },
    Toolbar(ShotAction),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolved {
    pub action: ShotAction,
    /// true 表示这次输入已被处理，后面的层不得再次消费。
    pub consumed: bool,
    pub delta: (i32, i32),
    /// Resize 时被拖动的边：1=左 2=右 3=上 4=下，其余为 0。
    pub edge: u8,
}

impl Resolved {
    fn none(consumed: bool) -> Self {
        Self {
            action: ShotAction::None,
            consumed,
            delta: (0, 0),
            edge: 0,
        }
    }

    fn act(action: ShotAction) -> Self {
        Self {
            action,
            consumed: true,
            delta: (0, 0),
            edge: 0,
        }
    }

    fn with_delta(action: ShotAction, delta: (i32, i32)) -> Self {
        Self {
            action,
            consumed: true,
            delta,
            edge: 0,
        }
    }

    fn with_edge(action: ShotAction, delta: (i32, i32), edge: u8) -> Self {
        Self {
            action,
            consumed: true,
            delta,
            edge,
        }
    }
}

fn arrow_dir(key: &str) -> Option<(i32, i32)> {
    match key {
        "Left" => Some((-1, 0)),
        "Right" => Some((1, 0)),
        "Up" => Some((0, -1)),
        "Down" => Some((0, 1)),
        _ => None,
    }
}

fn fullscreen_action(ctx: &InputContext) -> ShotAction {
    if ctx.screen_stage >= 1 {
        ShotAction::VirtualDesktop
    } else {
        ShotAction::Fullscreen
    }
}

/// 纯输入解析：一个事件经过优先级层后只产生一个结果。
pub fn resolve(ctx: &InputContext, event: &InputEvent, profile: &BindingProfile) -> Resolved {
    if let InputEvent::Toolbar(action) = event {
        // 工具栏按钮是显式命令，直接按动作表执行一次。
        return Resolved::act(*action);
    }

    // 1. 弹层：先收起弹层，其他输入被吃掉。
    if ctx.popup_open {
        return match event {
            InputEvent::Key { spec, .. } => {
                let chord = parse_chord(spec);
                if chord.as_ref().is_some_and(|c| c.key == "Esc") {
                    Resolved::act(ShotAction::DismissPopup)
                } else {
                    Resolved::none(true)
                }
            }
            InputEvent::RightClick => Resolved::act(ShotAction::DismissPopup),
            _ => Resolved::none(true),
        };
    }

    // 2. 中文输入法组合：候选键完全归输入法，Enter 不得复制截图。
    if ctx.ime_composing {
        return match event {
            InputEvent::Key { spec, .. } => {
                let chord = parse_chord(spec);
                if chord
                    .as_ref()
                    .is_some_and(|c| matches!(c.key.as_str(), "Enter" | "Esc"))
                {
                    Resolved::act(ShotAction::Ime)
                } else {
                    Resolved::none(true)
                }
            }
            _ => Resolved::none(true),
        };
    }

    // 3. 文字编辑：只服务输入框，Ctrl+C/Esc 不穿透成截图动作。
    if ctx.text_editing {
        return match event {
            InputEvent::RightClick => Resolved::act(ShotAction::CancelDraft),
            InputEvent::Key { .. } => Resolved::act(ShotAction::TextInput),
            _ => Resolved::none(true),
        };
    }

    // 4. 滚动长截图阶段：只认滚动与结束，滚轮不会穿透成调粗细/复制。
    if ctx.phase == ShotPhase::Scrolling {
        return match event {
            InputEvent::Wheel { delta } => Resolved::with_delta(
                ShotAction::ScrollStep,
                (0, (*delta).signum().clamp(-1, 1)),
            ),
            InputEvent::RightClick => Resolved::act(ShotAction::ExitScroll),
            InputEvent::Key { spec, .. } => {
                let Some(chord) = parse_chord(spec) else {
                    return Resolved::none(true);
                };
                match chord.key.as_str() {
                    "Esc" => Resolved::act(ShotAction::ExitScroll),
                    "Enter" => Resolved::act(ShotAction::Confirm),
                    _ => match profile.action_for_chord(&chord) {
                        Some(ShotAction::Back | ShotAction::Close) => {
                            Resolved::act(ShotAction::ExitScroll)
                        }
                        Some(ShotAction::SaveAs | ShotAction::QuickSave) => {
                            Resolved::act(ShotAction::Confirm)
                        }
                        _ => Resolved::none(true),
                    },
                }
            }
            _ => Resolved::none(true),
        };
    }

    // 5. 拖拽中：Esc 取消草稿，其余不触发一次性动作。
    if ctx.dragging {
        return match event {
            InputEvent::Key { spec, .. } => {
                let chord = parse_chord(spec);
                if chord.as_ref().is_some_and(|c| c.key == "Esc") {
                    Resolved::act(ShotAction::CancelDraft)
                } else {
                    Resolved::none(true)
                }
            }
            _ => Resolved::none(true),
        };
    }

    match ctx.phase {
        ShotPhase::Annotating => resolve_annotating(ctx, event, profile),
        ShotPhase::Selecting => resolve_selecting(ctx, event, profile),
        ShotPhase::Scrolling => unreachable!(),
    }
}

fn resolve_annotating(
    ctx: &InputContext,
    event: &InputEvent,
    profile: &BindingProfile,
) -> Resolved {
    // 6. 已选中的标注对象优先于空白双击复制。
    if ctx.selected_object {
        match event {
            InputEvent::Key { spec, .. } => {
                let chord = parse_chord(spec);
                match chord.as_ref().map(|c| c.key.as_str()) {
                    Some("Delete") => return Resolved::act(ShotAction::DeleteSelected),
                    Some("Esc") => return Resolved::act(ShotAction::Deselect),
                    _ => {}
                }
            }
            InputEvent::RightClick => return Resolved::act(ShotAction::Deselect),
            InputEvent::DoubleClick { .. } | InputEvent::MiddleClick => {
                return Resolved::none(true)
            }
            _ => {}
        }
    }

    match event {
        InputEvent::DoubleClick { blank_area } => {
            if *blank_area && profile.double_click_copy {
                Resolved::act(ShotAction::Copy)
            } else {
                // 双击控件/对象或原版习惯：消费掉，绝不误复制/误结束。
                Resolved::none(true)
            }
        }
        InputEvent::MiddleClick => {
            if profile.middle_pin {
                Resolved::act(ShotAction::Pin)
            } else {
                Resolved::none(false)
            }
        }
        InputEvent::RightClick => Resolved::act(ShotAction::Back),
        InputEvent::Wheel { delta } => {
            let step = if *delta >= 0 { 1 } else { -1 };
            match (profile.middle_pin, ctx.tool) {
                (true, ToolKind::Move) => Resolved::with_delta(ShotAction::WheelZoom, (step, 0)),
                _ => Resolved::with_delta(ShotAction::WheelWidth, (step, 0)),
            }
        }
        InputEvent::Key { spec, repeat } => {
            let Some(chord) = parse_chord(spec) else {
                return Resolved::none(false);
            };
            if let Some(dir) = arrow_dir(&chord.key) {
                // 方向键允许按住连续微调（可重复动作）。
                let edge = match chord.key.as_str() {
                    "Left" => 1,
                    "Right" => 2,
                    "Up" => 3,
                    "Down" => 4,
                    _ => 0,
                };
                if chord.alt || chord.ctrl {
                    // Ctrl 扩对应边：被拖的边沿方向键方向移动 1px。
                    return Resolved::with_edge(ShotAction::Resize, dir, edge);
                }
                if chord.shift {
                    // Shift 收对应边：被拖的边向反方向移动 1px。
                    return Resolved::with_edge(ShotAction::Resize, (-dir.0, -dir.1), edge);
                }
                return Resolved::with_delta(ShotAction::Nudge, dir);
            }
            if chord.key == "Delete" {
                return Resolved::act(ShotAction::DeleteSelected);
            }
            if chord.key == "Space" && profile.middle_pin {
                return Resolved::act(ShotAction::ToggleToolbar);
            }
            let Some(matched) = profile.action_for_chord(&chord) else {
                return Resolved::none(false);
            };
            let action = match matched {
                ShotAction::Confirm | ShotAction::Copy => ShotAction::Copy,
                ShotAction::Fullscreen => fullscreen_action(ctx),
                ShotAction::Back => ShotAction::Back,
                other => other,
            };
            if *repeat && !action.repeatable() {
                return Resolved::none(true);
            }
            Resolved::act(action)
        }
        InputEvent::Toolbar(action) => Resolved::act(*action),
    }
}

fn resolve_selecting(ctx: &InputContext, event: &InputEvent, profile: &BindingProfile) -> Resolved {
    match event {
        InputEvent::DoubleClick { .. } => Resolved::act(ShotAction::VirtualDesktop),
        InputEvent::RightClick => Resolved::act(ShotAction::Close),
        InputEvent::MiddleClick => Resolved::none(false),
        InputEvent::Wheel { .. } => Resolved::none(false),
        InputEvent::Toolbar(action) => Resolved::act(*action),
        InputEvent::Key { spec, repeat } => {
            let Some(chord) = parse_chord(spec) else {
                return Resolved::none(false);
            };
            if chord.key == "Space" && profile.middle_pin {
                return Resolved::act(ShotAction::ToggleToolbar);
            }
            if let Some(action) = profile.action_for_chord(&chord) {
                let resolved = match action {
                    ShotAction::Confirm => ShotAction::VirtualDesktop,
                    ShotAction::Copy => return Resolved::none(false),
                    ShotAction::Close | ShotAction::Back => ShotAction::Close,
                    ShotAction::Fullscreen => fullscreen_action(ctx),
                    ShotAction::ScrollCapture => ShotAction::ScrollCapture,
                    _ => return Resolved::none(true),
                };
                if *repeat && !resolved.repeatable() {
                    return Resolved::none(true);
                }
                return Resolved::act(resolved);
            }
            if chord.key == "Esc" {
                return Resolved::act(ShotAction::Close);
            }
            if chord.key == "Enter" {
                return Resolved::act(ShotAction::VirtualDesktop);
            }
            Resolved::none(false)
        }
    }
}

#[cfg(test)]
mod shot_profile_tests {
    use super::*;
    use crate::config::from_toml;

    fn legacy_custom() -> Config {
        let mut c = Config::legacy_default();
        c.key_shot_pin = "Ctrl+Alt+P".to_owned();
        c.key_shot_scroll = "Ctrl+Shift+X".to_owned();
        c
    }

    fn key(spec: &str) -> InputEvent {
        InputEvent::Key {
            spec: spec.to_owned(),
            repeat: false,
        }
    }

    fn repeat(spec: &str) -> InputEvent {
        InputEvent::Key {
            spec: spec.to_owned(),
            repeat: true,
        }
    }

    #[test]
    fn shot_profile_legacy_migration_preserves_custom_keys() {
        let text = "key_shot_pin = \"Ctrl+Alt+P\"\nkey_shot_scroll = \"Ctrl+Shift+X\"\n";
        let cfg = from_toml(text).expect("legacy config must load");
        assert_eq!(cfg.shot_profile, "legacy");
        assert_eq!(cfg.key_shot_pin, "Ctrl+Alt+P");
        assert_eq!(cfg.key_shot_scroll, "Ctrl+Shift+X");
        assert_eq!(cfg.key_shot_quick_save, "");
        let p = BindingProfile::from_config(&cfg);
        assert_eq!(p.id, ProfileId::Legacy);
        assert_eq!(p.binding(ShotAction::Pin), Some("Ctrl+Alt+P"));
        assert_eq!(p.binding(ShotAction::ScrollCapture), Some("Ctrl+Shift+X"));
        assert_eq!(p.binding(ShotAction::QuickSave), None);
        assert!(!p.double_click_copy, "旧习惯不自动获得新双击手势");
    }

    #[test]
    fn shot_profile_fresh_install_uses_quick_scheme() {
        let cfg = Config::default();
        assert_eq!(cfg.shot_profile, "quick");
        let p = BindingProfile::from_config(&cfg);
        assert_eq!(p.binding(ShotAction::Pin), Some("Ctrl+T"));
        assert_eq!(p.binding(ShotAction::ScrollCapture), Some("L"));
        assert_eq!(p.binding(ShotAction::QuickSave), Some("Ctrl+Shift+S"));
        assert_eq!(p.binding(ShotAction::Ocr), Some("Shift+C"));
        assert_eq!(p.binding(ShotAction::Fullscreen), Some("Ctrl+A"));
        assert_eq!(p.binding(ShotAction::SaveAs), Some("Ctrl+S"));
        assert!(p.double_click_copy && p.middle_pin);
        // 全局热键保持原默认值，不因新方案被改动
        assert_eq!(cfg.hotkey, "Ctrl+Shift+V");
        assert_eq!(cfg.capture_hotkey, "Ctrl+Shift+A");
        assert_eq!(cfg.search_hotkey, "Ctrl+Shift+F");
    }

    #[test]
    fn shot_profile_switch_lists_changes_and_keeps_globals() {
        let mut cfg = legacy_custom();
        let globals_before = (
            cfg.hotkey.clone(),
            cfg.capture_hotkey.clone(),
            cfg.search_hotkey.clone(),
        );
        let current = BindingProfile::from_config(&cfg);
        let plan = current.plan_switch(ProfileId::Quick, &global_hotkeys(&cfg));
        assert!(!plan.blocked(), "conflicts: {:?}", plan.conflicts);
        let changed: Vec<ShotAction> = plan.changes.iter().map(|c| c.action).collect();
        assert!(changed.contains(&ShotAction::Pin));
        assert!(changed.contains(&ShotAction::ScrollCapture));
        assert!(changed.contains(&ShotAction::QuickSave));
        assert!(changed.contains(&ShotAction::Ocr));
        assert!(changed.contains(&ShotAction::Fullscreen));
        assert!(plan.describe_changes().contains("贴图"));
        assert!(switch_in_config(&mut cfg, ProfileId::Quick));
        assert_eq!(cfg.shot_profile, "quick");
        assert_eq!(cfg.key_shot_pin, "Ctrl+T");
        assert!(!cfg.shot_bindings_prev.is_empty(), "切换前原绑定要留备份");
        assert_eq!(
            (
                cfg.hotkey.clone(),
                cfg.capture_hotkey.clone(),
                cfg.search_hotkey.clone()
            ),
            globals_before,
            "切换方案不得改全局热键"
        );
    }

    #[test]
    fn shot_profile_switch_conflict_blocks_and_reports() {
        let cfg = legacy_custom();
        let current = BindingProfile::from_config(&cfg);
        let plan = current.plan_switch(ProfileId::Quick, &["Ctrl+T".to_owned()]);
        assert!(plan.blocked());
        assert!(plan
            .conflicts
            .iter()
            .any(|c| c.contains("贴图") && c.contains("Ctrl+T")));
        assert_eq!(plan.apply(&current), current);
        let before = cfg.clone();
        let mut cfg2 = cfg.clone();
        // 模拟全局热键与目标方案冲突：直接验证 switch_in_config 的冲突保护
        cfg2.capture_hotkey = "Ctrl+T".to_owned();
        assert!(!switch_in_config(&mut cfg2, ProfileId::Quick));
        assert_eq!(cfg2.key_shot_pin, before.key_shot_pin);
        // 保留 Ctrl+1..9 不作为截图绑定
        let mut dup = BindingProfile::quick();
        dup.set_binding(ShotAction::Undo, "Ctrl+1");
        assert!(dup
            .conflicts_with_globals(&[])
            .iter()
            .any(|c| c.contains("Ctrl+1")));
    }

    #[test]
    fn shot_profile_restore_original_custom_bindings() {
        let mut cfg = legacy_custom();
        assert!(switch_in_config(&mut cfg, ProfileId::Quick));
        assert_eq!(cfg.key_shot_pin, "Ctrl+T");
        let restored = restore_in_config(&mut cfg).expect("backup exists");
        assert_eq!(restored, ProfileId::Legacy);
        assert_eq!(cfg.shot_profile, "legacy");
        assert_eq!(cfg.key_shot_pin, "Ctrl+Alt+P");
        assert_eq!(cfg.key_shot_scroll, "Ctrl+Shift+X");
        assert_eq!(cfg.key_shot_quick_save, "");
        assert!(cfg.shot_bindings_prev.is_empty());
        assert!(restore_in_config(&mut cfg).is_none());
    }

    #[test]
    fn shot_profile_duplicate_bindings_reported() {
        let mut cfg = Config::legacy_default();
        cfg.key_shot_pin = "Ctrl+C".to_owned();
        let p = BindingProfile::from_config(&cfg);
        let conflicts = p.conflicts();
        assert!(conflicts.iter().any(|c| c.contains("Ctrl+C")));
        // 校验层也不允许重复
        assert!(cfg.validate().is_err());
        let backup = p.to_backup_string();
        let round = BindingProfile::from_backup_string(&backup).unwrap();
        assert_eq!(round, p);
    }

    #[test]
    fn shot_profile_hints_sync_with_live_bindings() {
        let legacy = BindingProfile::from_config(&legacy_custom());
        assert!(legacy.hint(ShotAction::Pin).contains("Ctrl+Alt+P"));
        assert!(!legacy.hint(ShotAction::Pin).contains("中键"));
        assert!(legacy.hint(ShotAction::QuickSave).contains("未绑定"));
        assert!(legacy.hint(ShotAction::Copy).contains("Ctrl+C"));
        assert!(legacy.hint(ShotAction::Copy).contains("Enter"));
        let quick = BindingProfile::quick();
        assert!(quick.hint(ShotAction::Pin).contains("Ctrl+T"));
        assert!(quick.hint(ShotAction::Pin).contains("中键"));
        assert!(quick.hint(ShotAction::QuickSave).contains("Ctrl+Shift+S"));
        assert!(quick.hint(ShotAction::Copy).contains("双击选区空白"));
        assert!(quick.hint(ShotAction::Fullscreen).contains("Ctrl+A"));
        // 提示里给出的主键必须能被 resolve 命中
        let ctx = InputContext {
            phase: ShotPhase::Annotating,
            tool: ToolKind::Shape,
            ..Default::default()
        };
        for (action, hint) in quick.all_hints() {
            if let Some(spec) = quick.binding(action) {
                assert!(hint.contains(spec));
                let hit = resolve(&ctx, &key(spec), &quick);
                if !matches!(
                    action,
                    ShotAction::Fullscreen | ShotAction::Back | ShotAction::Close
                ) {
                    assert_eq!(
                        hit.action,
                        match action {
                            ShotAction::Confirm => ShotAction::Copy,
                            other => other,
                        },
                        "hint key {spec} for {action:?} must resolve"
                    );
                }
            }
        }
    }

    #[test]
    fn shot_profile_resolve_priority_layers() {
        let quick = BindingProfile::quick();
        let base = InputContext {
            phase: ShotPhase::Annotating,
            tool: ToolKind::Brush,
            ..Default::default()
        };
        let popup = InputContext {
            popup_open: true,
            ..base
        };
        assert_eq!(
            resolve(&popup, &key("Esc"), &quick).action,
            ShotAction::DismissPopup
        );
        assert_eq!(
            resolve(&popup, &key("Enter"), &quick).action,
            ShotAction::None
        );
        let ime = InputContext {
            ime_composing: true,
            text_editing: true,
            ..base
        };
        let r = resolve(&ime, &key("Enter"), &quick);
        assert_eq!(r.action, ShotAction::Ime);
        assert!(r.consumed);
        let text = InputContext {
            text_editing: true,
            ..base
        };
        let r = resolve(&text, &key("Ctrl+C"), &quick);
        assert_eq!(r.action, ShotAction::TextInput);
        let scroll = InputContext {
            phase: ShotPhase::Scrolling,
            ..base
        };
        assert_eq!(
            resolve(&scroll, &key("Esc"), &quick).action,
            ShotAction::ExitScroll
        );
        assert_eq!(
            resolve(&scroll, &InputEvent::Wheel { delta: -120 }, &quick).action,
            ShotAction::ScrollStep
        );
        assert_eq!(
            resolve(&scroll, &key("Ctrl+Shift+S"), &quick).action,
            ShotAction::Confirm
        );
        let drag = InputContext {
            dragging: true,
            ..base
        };
        assert_eq!(
            resolve(&drag, &key("Esc"), &quick).action,
            ShotAction::CancelDraft
        );
        assert_eq!(
            resolve(&drag, &key("Ctrl+C"), &quick).action,
            ShotAction::None
        );
        let obj = InputContext {
            selected_object: true,
            ..base
        };
        assert_eq!(
            resolve(&obj, &key("Delete"), &quick).action,
            ShotAction::DeleteSelected
        );
        assert_eq!(
            resolve(&obj, &key("Esc"), &quick).action,
            ShotAction::Deselect
        );
        assert_eq!(
            resolve(&obj, &InputEvent::DoubleClick { blank_area: true }, &quick).action,
            ShotAction::None
        );
    }

    #[test]
    fn shot_profile_resolve_quick_copy_and_double_click() {
        let quick = BindingProfile::quick();
        let annot = InputContext {
            phase: ShotPhase::Annotating,
            tool: ToolKind::Shape,
            ..Default::default()
        };
        assert_eq!(
            resolve(&annot, &key("Enter"), &quick).action,
            ShotAction::Copy
        );
        assert_eq!(
            resolve(&annot, &key("Ctrl+C"), &quick).action,
            ShotAction::Copy
        );
        assert_eq!(
            resolve(
                &annot,
                &InputEvent::DoubleClick { blank_area: true },
                &quick
            )
            .action,
            ShotAction::Copy
        );
        assert_eq!(
            resolve(
                &annot,
                &InputEvent::DoubleClick { blank_area: false },
                &quick
            )
            .action,
            ShotAction::None
        );
        assert_eq!(
            resolve(&annot, &InputEvent::MiddleClick, &quick).action,
            ShotAction::Pin
        );
        let legacy = BindingProfile::legacy();
        let old = resolve(
            &annot,
            &InputEvent::DoubleClick { blank_area: true },
            &legacy,
        );
        assert_eq!(old.action, ShotAction::None);
        assert!(
            old.consumed,
            "legacy double-click must be consumed, not accidentally copy"
        );
    }

    #[test]
    fn shot_profile_resolve_legacy_long_screenshot_never_quick_saves() {
        let legacy = BindingProfile::from_config(&legacy_custom());
        let annot = InputContext {
            phase: ShotPhase::Annotating,
            tool: ToolKind::Shape,
            ..Default::default()
        };
        assert_eq!(
            resolve(&annot, &key("Ctrl+Shift+X"), &legacy).action,
            ShotAction::ScrollCapture
        );
        assert_eq!(
            resolve(&annot, &key("Ctrl+Shift+S"), &legacy).action,
            ShotAction::None
        );
        assert_eq!(resolve(&annot, &key("L"), &legacy).action, ShotAction::None);
        let quick = BindingProfile::quick();
        assert_eq!(
            resolve(&annot, &key("Ctrl+Shift+S"), &quick).action,
            ShotAction::QuickSave
        );
        assert_eq!(
            resolve(&annot, &key("L"), &quick).action,
            ShotAction::ScrollCapture
        );
        assert_eq!(
            resolve(&annot, &key("Ctrl+S"), &quick).action,
            ShotAction::SaveAs
        );
        assert_eq!(
            resolve(&annot, &key("Shift+C"), &quick).action,
            ShotAction::Ocr
        );
        assert_eq!(
            resolve(&annot, &key("Ctrl+T"), &quick).action,
            ShotAction::Pin
        );
    }

    #[test]
    fn shot_profile_repeat_and_arrow_micro_adjust() {
        let quick = BindingProfile::quick();
        let annot = InputContext {
            phase: ShotPhase::Annotating,
            tool: ToolKind::Shape,
            ..Default::default()
        };
        let r = resolve(&annot, &repeat("Ctrl+C"), &quick);
        assert!(r.consumed);
        assert_eq!(r.action, ShotAction::None, "一次性动作长按不重复触发");
        let r = resolve(&annot, &repeat("Right"), &quick);
        assert_eq!(r.action, ShotAction::Nudge);
        assert_eq!(r.delta, (1, 0));
        let r = resolve(&annot, &key("Left"), &quick);
        assert_eq!((r.action, r.delta), (ShotAction::Nudge, (-1, 0)));
        // Shift 收对应边；Ctrl 扩对应边
        let r = resolve(&annot, &key("Shift+Right"), &quick);
        assert_eq!(r.action, ShotAction::Resize);
        assert_eq!(r.delta, (-1, 0));
        let r = resolve(&annot, &key("Shift+Left"), &quick);
        assert_eq!(r.delta, (1, 0));
        let r = resolve(&annot, &key("Ctrl+Down"), &quick);
        assert_eq!((r.action, r.delta), (ShotAction::Resize, (0, 1)));
        let r = resolve(&annot, &key("Shift+Up"), &quick);
        assert_eq!((r.action, r.delta), (ShotAction::Resize, (0, 1)));
    }

    #[test]
    fn shot_profile_space_and_wheel_follow_scheme_and_tool() {
        let quick = BindingProfile::quick();
        let legacy = BindingProfile::legacy();
        let move_annot = InputContext {
            phase: ShotPhase::Annotating,
            tool: ToolKind::Move,
            ..Default::default()
        };
        let brush_annot = InputContext {
            phase: ShotPhase::Annotating,
            tool: ToolKind::Brush,
            ..Default::default()
        };
        assert_eq!(
            resolve(&move_annot, &InputEvent::Wheel { delta: 120 }, &quick).action,
            ShotAction::WheelZoom
        );
        assert_eq!(
            resolve(&brush_annot, &InputEvent::Wheel { delta: 120 }, &quick).action,
            ShotAction::WheelWidth
        );
        assert_eq!(
            resolve(&move_annot, &InputEvent::Wheel { delta: 120 }, &legacy).action,
            ShotAction::WheelWidth
        );
        assert_eq!(
            resolve(&brush_annot, &key("Space"), &quick).action,
            ShotAction::ToggleToolbar
        );
        assert_eq!(
            resolve(&brush_annot, &key("Space"), &legacy).action,
            ShotAction::None
        );
    }

    #[test]
    fn shot_profile_fullscreen_cycles_then_virtual_desktop() {
        let quick = BindingProfile::quick();
        let selecting = InputContext::default();
        assert_eq!(
            resolve(&selecting, &key("Ctrl+A"), &quick).action,
            ShotAction::Fullscreen
        );
        let stage1 = InputContext {
            screen_stage: 1,
            ..selecting
        };
        assert_eq!(
            resolve(&stage1, &key("Ctrl+A"), &quick).action,
            ShotAction::VirtualDesktop
        );
        assert_eq!(
            resolve(&selecting, &key("Enter"), &quick).action,
            ShotAction::VirtualDesktop
        );
        assert_eq!(
            resolve(&selecting, &key("Esc"), &quick).action,
            ShotAction::Close
        );
        let legacy = BindingProfile::legacy();
        assert_eq!(
            resolve(&selecting, &key("Ctrl+A"), &legacy).action,
            ShotAction::None
        );
    }

    #[test]
    fn shot_profile_no_silent_global_or_reserved_keys() {
        let cfg = Config::default();
        let p = BindingProfile::from_config(&cfg);
        for (_, spec) in &p.bindings {
            if spec.is_empty() {
                continue;
            }
            let chord = parse_chord(spec).expect("bindings are canonical");
            assert!(
                !spec.to_ascii_lowercase().contains("win"),
                "不绑定 Win 全局键"
            );
            if chord.ctrl && !chord.alt && !chord.shift && chord.key.len() == 1 {
                assert!(
                    !chord.key.chars().next().unwrap().is_ascii_digit(),
                    "不静默占用 Ctrl+数字: {spec}"
                );
            }
        }
        assert!(parse_chord("Ctrl+1").is_some());
        // 快捷保存/OCR 与全局热键默认值不冲突
        assert!(cfg.validate().is_ok());
    }
}
