//! 粘贴/复制动作：先登记回声 → 写剪贴板（失败撤销）→ 校验原窗口/进程/前台 → 才发 Ctrl+V。
//!
//! 所有外部副作用都走可注入接口，测试用假实现断言「目标变化或恢复失败时发送按键次数为 0」。
//! 文件条目写回真实 CF_HDROP 文件列表；“复制路径”单列为文本路径。

use clippin_core::ipc::{self, Request, Response};
use clippin_core::model::{ClipItem, ItemKind};

pub trait ClipboardWriter {
    fn write_text(&mut self, text: &str) -> Result<(), String>;
    fn write_files(&mut self, files: &[String]) -> Result<(), String>;
    fn write_image(&mut self, path: &str) -> Result<(), String>;
}

pub trait FocusApi {
    fn current_foreground(&self) -> isize;
    fn pid_of_window(&self, hwnd: isize) -> Option<u32>;
    fn this_pid(&self) -> u32;
    /// 尝试把目标窗口恢复为前台；返回是否调用成功（仍需复查当前前台）。
    fn restore_foreground(&mut self, hwnd: isize) -> bool;
    fn send_paste(&mut self);
}

pub trait EchoApi {
    fn register(&mut self, hash: &str, text: &str) -> Result<(), String>;
    fn revoke(&mut self, hash: &str, text: &str) -> Result<(), String>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum CopyOutcome {
    Copied,
    Failed(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum PasteOutcome {
    /// 复制成功并已向确认过的原窗口发送粘贴键。
    Pasted,
    /// 只复制成功、未发送任何按键（目标窗口变化/恢复失败），界面应提示手动粘贴。
    CopiedOnly,
    Failed(String),
}

/// 文件条目的真实文件列表（来自入库时写入的 text，一行一个路径）。
pub fn file_list(item: &ClipItem) -> Option<Vec<String>> {
    if !matches!(item.kind, ItemKind::Files) {
        return None;
    }
    let files: Vec<String> = item
        .text
        .as_deref()?
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    if files.is_empty() {
        None
    } else {
        Some(files)
    }
}

/// 回声指纹：文本/文件按各自 kind 计算内容 hash，图片按像素指纹；文本侧保留全文用于精确匹配。
fn echo_payload(item: &ClipItem) -> (String, String) {
    match item.kind {
        ItemKind::Image => {
            let hash = item
                .blob_path
                .as_deref()
                .and_then(|path| std::fs::read(path).ok())
                .and_then(|bytes| clippin_core::image_util::png_fingerprint(&bytes))
                .unwrap_or_default();
            (hash, String::new())
        }
        ItemKind::Files => {
            let text = item.text.clone().unwrap_or_default();
            let hash = clippin_core::hash::content_hash("files", text.as_bytes());
            (hash, text)
        }
        ItemKind::Text | ItemKind::Html | ItemKind::Rtf => {
            let text = item.text.clone().unwrap_or_default();
            let hash = clippin_core::hash::content_hash("text", text.as_bytes());
            (hash, text)
        }
    }
}

/// 先登记回声，再写剪贴板；写失败撤销登记。返回写入结果。
fn write_with_echo(
    writer: &mut dyn ClipboardWriter,
    echo: &mut dyn EchoApi,
    item: &ClipItem,
) -> Result<(), String> {
    let (hash, echo_text) = echo_payload(item);
    let registered = echo.register(&hash, &echo_text).is_ok();
    let written = match item.kind {
        ItemKind::Image => match item.blob_path.as_deref() {
            Some(path) => writer.write_image(path),
            None => Err("图片路径丢失".to_owned()),
        },
        ItemKind::Files => match file_list(item) {
            Some(files) => writer.write_files(&files),
            None => Err("文件列表为空".to_owned()),
        },
        ItemKind::Text | ItemKind::Html | ItemKind::Rtf => match item.text.as_deref() {
            Some(text) => writer.write_text(text),
            None => Err("文本内容为空".to_owned()),
        },
    };
    if written.is_err() && registered {
        let _ = echo.revoke(&hash, &echo_text);
    }
    written
}

/// 只写剪贴板（图片→CF_DIB、文件→CF_HDROP、文本→Unicode）。
pub fn copy_item(
    writer: &mut dyn ClipboardWriter,
    echo: &mut dyn EchoApi,
    item: &ClipItem,
) -> CopyOutcome {
    match write_with_echo(writer, echo, item) {
        Ok(()) => CopyOutcome::Copied,
        Err(err) => CopyOutcome::Failed(err),
    }
}

/// 文件条目的「复制路径」：只把路径文本写进剪贴板，不写文件列表。
pub fn copy_path_item(
    writer: &mut dyn ClipboardWriter,
    echo: &mut dyn EchoApi,
    item: &ClipItem,
) -> CopyOutcome {
    let Some(files) = file_list(item) else {
        return CopyOutcome::Failed("不是文件条目".to_owned());
    };
    let text = files.join("\r\n");
    let hash = clippin_core::hash::content_hash("text", text.as_bytes());
    let registered = echo.register(&hash, &text).is_ok();
    match writer.write_text(&text) {
        Ok(()) => CopyOutcome::Copied,
        Err(err) => {
            if registered {
                let _ = echo.revoke(&hash, &text);
            }
            CopyOutcome::Failed(err)
        }
    }
}

/// 粘贴：写剪贴板 → 校验原窗口所属进程（不能是自己/未知）→ 恢复前台并复查 → 才发送粘贴键。
pub fn paste_item(
    writer: &mut dyn ClipboardWriter,
    echo: &mut dyn EchoApi,
    focus: &mut dyn FocusApi,
    target: isize,
    item: &ClipItem,
) -> PasteOutcome {
    if let CopyOutcome::Failed(err) = copy_item(writer, echo, item) {
        return PasteOutcome::Failed(err);
    }
    if target == 0 {
        return PasteOutcome::CopiedOnly;
    }
    let me = focus.this_pid();
    let target_pid = match focus.pid_of_window(target) {
        Some(pid) if pid != 0 && pid != me => pid,
        _ => return PasteOutcome::CopiedOnly,
    };
    if focus.current_foreground() != target && !focus.restore_foreground(target) {
        return PasteOutcome::CopiedOnly;
    }
    // 恢复后再复查一次：前台必须是原窗口，且仍属于同一个非自身进程。
    if focus.current_foreground() != target {
        return PasteOutcome::CopiedOnly;
    }
    match focus.pid_of_window(target) {
        Some(pid) if pid == target_pid && pid != me => {}
        _ => return PasteOutcome::CopiedOnly,
    }
    focus.send_paste();
    PasteOutcome::Pasted
}

/// 表情直达输入框：写剪贴板（文本或图片字节）→ 校验原窗口 → 发 Ctrl+V。
/// 表情不是历史条目，不需要回声登记；其余安全检查与 `paste_item` 相同。
pub fn paste_emoji(
    writer: &mut dyn ClipboardWriter,
    focus: &mut dyn FocusApi,
    target: isize,
    content: EmojiContent<'_>,
) -> PasteOutcome {
    let written = match content {
        EmojiContent::Text(s) => writer.write_text(s),
        EmojiContent::Image(path) => writer.write_image(path),
    };
    if let Err(err) = written {
        return PasteOutcome::Failed(err);
    }
    if target == 0 {
        return PasteOutcome::CopiedOnly;
    }
    let me = focus.this_pid();
    let target_pid = match focus.pid_of_window(target) {
        Some(pid) if pid != 0 && pid != me => pid,
        _ => return PasteOutcome::CopiedOnly,
    };
    if focus.current_foreground() != target && !focus.restore_foreground(target) {
        return PasteOutcome::CopiedOnly;
    }
    if focus.current_foreground() != target {
        return PasteOutcome::CopiedOnly;
    }
    match focus.pid_of_window(target) {
        Some(pid) if pid == target_pid && pid != me => {}
        _ => return PasteOutcome::CopiedOnly,
    }
    focus.send_paste();
    PasteOutcome::Pasted
}

/// 表情内容：Unicode 文本，或图库里的 PNG 路径。
pub enum EmojiContent<'a> {
    Text(&'a str),
    Image(&'a str),
}

// ---------------------------------------------------------------- Windows 实现

pub struct SystemClipboard;

impl ClipboardWriter for SystemClipboard {
    fn write_text(&mut self, text: &str) -> Result<(), String> {
        clippin_core::clipboard::write_text(text).map_err(|err| format!("{err:#}"))
    }

    fn write_files(&mut self, files: &[String]) -> Result<(), String> {
        clippin_core::clipboard::write_files(files).map_err(|err| format!("{err:#}"))
    }

    fn write_image(&mut self, path: &str) -> Result<(), String> {
        clippin_core::clipboard::write_image_file(path).map_err(|err| format!("{err:#}"))
    }
}

pub struct SystemEcho;

impl EchoApi for SystemEcho {
    fn register(&mut self, hash: &str, text: &str) -> Result<(), String> {
        match ipc::call(&Request::EchoRegister {
            hash: hash.to_owned(),
            text: text.to_owned(),
        }) {
            Ok(Response::Ok) => Ok(()),
            Ok(Response::Err(err)) => Err(err),
            Ok(_) => Err("未预期响应".to_owned()),
            Err(err) => Err(err.to_string()),
        }
    }

    fn revoke(&mut self, hash: &str, text: &str) -> Result<(), String> {
        match ipc::call(&Request::EchoRevoke {
            hash: hash.to_owned(),
            text: text.to_owned(),
        }) {
            Ok(Response::Ok) => Ok(()),
            Ok(Response::Err(err)) => Err(err),
            Ok(_) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }
}

pub struct SystemFocus;

impl FocusApi for SystemFocus {
    fn current_foreground(&self) -> isize {
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() as isize }
    }

    fn pid_of_window(&self, hwnd: isize) -> Option<u32> {
        if hwnd == 0 {
            return None;
        }
        unsafe {
            let mut pid: u32 = 0;
            let thread = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                hwnd as _, &mut pid,
            );
            if thread == 0 || pid == 0 {
                None
            } else {
                Some(pid)
            }
        }
    }

    fn this_pid(&self) -> u32 {
        std::process::id()
    }

    fn restore_foreground(&mut self, hwnd: isize) -> bool {
        unsafe {
            use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
            };
            let target = hwnd as _;
            if SetForegroundWindow(target) != 0 {
                return true;
            }
            let fg = GetForegroundWindow();
            let fg_thread = GetWindowThreadProcessId(fg, std::ptr::null_mut());
            let me = GetCurrentThreadId();
            if fg_thread == 0 || fg_thread == me {
                return false;
            }
            AttachThreadInput(me, fg_thread, 1);
            let ok = SetForegroundWindow(target) != 0;
            AttachThreadInput(me, fg_thread, 0);
            ok
        }
    }

    fn send_paste(&mut self) {
        unsafe {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                keybd_event, KEYEVENTF_KEYUP, VK_CONTROL,
            };
            std::thread::sleep(std::time::Duration::from_millis(60));
            keybd_event(VK_CONTROL as u8, 0, 0, 0);
            keybd_event(b'V', 0, 0, 0);
            keybd_event(b'V', 0, KEYEVENTF_KEYUP, 0);
            keybd_event(VK_CONTROL as u8, 0, KEYEVENTF_KEYUP, 0);
        }
    }
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeWriter {
        log: Vec<String>,
        fail_write: bool,
        files: Vec<String>,
        text: Option<String>,
    }

    impl ClipboardWriter for FakeWriter {
        fn write_text(&mut self, text: &str) -> Result<(), String> {
            self.log.push("write-text".into());
            if self.fail_write {
                return Err("剪贴板被占用".into());
            }
            self.text = Some(text.to_owned());
            Ok(())
        }
        fn write_files(&mut self, files: &[String]) -> Result<(), String> {
            self.log.push("write-files".into());
            if self.fail_write {
                return Err("剪贴板被占用".into());
            }
            self.files = files.to_vec();
            Ok(())
        }
        fn write_image(&mut self, _path: &str) -> Result<(), String> {
            self.log.push("write-image".into());
            if self.fail_write {
                return Err("剪贴板被占用".into());
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct FakeEcho {
        log: Vec<String>,
        revokes: usize,
    }

    impl EchoApi for FakeEcho {
        fn register(&mut self, _hash: &str, _text: &str) -> Result<(), String> {
            self.log.push("echo-register".into());
            Ok(())
        }
        fn revoke(&mut self, _hash: &str, _text: &str) -> Result<(), String> {
            self.log.push("echo-revoke".into());
            self.revokes += 1;
            Ok(())
        }
    }

    struct FakeFocus {
        fg: isize,
        target: isize,
        target_pid: Option<u32>,
        this_pid: u32,
        restore_ok: bool,
        restore_changes_to_other: bool,
        sends: usize,
    }

    impl FakeFocus {
        fn new(target: isize) -> Self {
            Self {
                fg: target,
                target,
                target_pid: Some(4242),
                this_pid: 100,
                restore_ok: true,
                restore_changes_to_other: false,
                sends: 0,
            }
        }
    }

    impl FocusApi for FakeFocus {
        fn current_foreground(&self) -> isize {
            self.fg
        }
        fn pid_of_window(&self, hwnd: isize) -> Option<u32> {
            if hwnd == self.target {
                self.target_pid
            } else if hwnd == 999 {
                Some(777)
            } else {
                None
            }
        }
        fn this_pid(&self) -> u32 {
            self.this_pid
        }
        fn restore_foreground(&mut self, hwnd: isize) -> bool {
            if !self.restore_ok {
                return false;
            }
            self.fg = if self.restore_changes_to_other {
                999
            } else {
                hwnd
            };
            true
        }
        fn send_paste(&mut self) {
            self.sends += 1;
        }
    }

    fn text_item(text: &str) -> ClipItem {
        ClipItem {
            id: 1,
            kind: ItemKind::Text,
            preview: text.to_owned(),
            text: Some(text.to_owned()),
            source_app: None,
            size: text.len() as i64,
            pinned: false,
            created_at: 0,
            blob_path: None,
        }
    }

    fn files_item(files: &[&str]) -> ClipItem {
        ClipItem {
            id: 2,
            kind: ItemKind::Files,
            preview: files[0].to_owned(),
            text: Some(files.join("\n")),
            source_app: None,
            size: 0,
            pinned: false,
            created_at: 0,
            blob_path: None,
        }
    }

    #[test]
    fn paste_verified_target_sends_keys_once() {
        let item = text_item("hello");
        let mut writer = FakeWriter::default();
        let mut echo = FakeEcho::default();
        let mut focus = FakeFocus::new(555);
        let out = paste_item(&mut writer, &mut echo, &mut focus, 555, &item);
        assert_eq!(out, PasteOutcome::Pasted);
        assert_eq!(focus.sends, 1);
        assert_eq!(writer.text.as_deref(), Some("hello"));
    }

    #[test]
    fn paste_focus_changed_during_restore_sends_zero_keys() {
        let item = text_item("hello");
        let mut writer = FakeWriter::default();
        let mut echo = FakeEcho::default();
        let mut focus = FakeFocus::new(555);
        focus.fg = 999; // 复制后前台变了
        focus.restore_changes_to_other = true;
        let out = paste_item(&mut writer, &mut echo, &mut focus, 555, &item);
        assert_eq!(out, PasteOutcome::CopiedOnly);
        assert_eq!(focus.sends, 0, "目标变化时绝不能向其他窗口发送按键");
    }

    #[test]
    fn paste_restore_failure_sends_zero_keys() {
        let item = text_item("hello");
        let mut writer = FakeWriter::default();
        let mut echo = FakeEcho::default();
        let mut focus = FakeFocus::new(555);
        focus.fg = 999;
        focus.restore_ok = false;
        let out = paste_item(&mut writer, &mut echo, &mut focus, 555, &item);
        assert_eq!(out, PasteOutcome::CopiedOnly);
        assert_eq!(focus.sends, 0);
        assert_eq!(writer.text.as_deref(), Some("hello"), "仍然只复制不丢内容");
    }

    #[test]
    fn paste_target_pid_unknown_or_self_blocks_send() {
        let item = text_item("hello");
        // 目标窗口所属进程未知
        let mut writer = FakeWriter::default();
        let mut echo = FakeEcho::default();
        let mut focus = FakeFocus::new(555);
        focus.target_pid = None;
        assert_eq!(
            paste_item(&mut writer, &mut echo, &mut focus, 555, &item),
            PasteOutcome::CopiedOnly
        );
        assert_eq!(focus.sends, 0);

        // 目标窗口属于自己（面板自身）
        let mut writer = FakeWriter::default();
        let mut echo = FakeEcho::default();
        let mut focus = FakeFocus::new(555);
        focus.target_pid = Some(100);
        focus.this_pid = 100;
        assert_eq!(
            paste_item(&mut writer, &mut echo, &mut focus, 555, &item),
            PasteOutcome::CopiedOnly
        );
        assert_eq!(focus.sends, 0);
    }

    #[test]
    fn paste_file_item_uses_real_file_list_and_copy_path_uses_text() {
        let files = ["C:\\data\\a.txt", "C:\\data\\报告.pdf"];
        let item = files_item(&files);

        // 正常粘贴：写真实文件列表（CF_HDROP），不是把路径拼成纯文本
        let mut writer = FakeWriter::default();
        let mut echo = FakeEcho::default();
        let mut focus = FakeFocus::new(555);
        let out = paste_item(&mut writer, &mut echo, &mut focus, 555, &item);
        assert_eq!(out, PasteOutcome::Pasted);
        assert_eq!(writer.files, files);
        assert!(writer.text.is_none(), "文件条目不应退化成文本粘贴");

        // 复制路径：单独动作，写路径文本
        let mut writer = FakeWriter::default();
        let mut echo = FakeEcho::default();
        assert_eq!(
            copy_path_item(&mut writer, &mut echo, &item),
            CopyOutcome::Copied
        );
        let text = writer.text.expect("复制路径应写入文本");
        assert!(text.contains("C:\\data\\a.txt") && text.contains("C:\\data\\报告.pdf"));
        assert!(writer.files.is_empty());
    }

    #[test]
    fn paste_echo_registered_before_write_and_revoked_on_failure() {
        let item = text_item("copied");

        // 失败路径：先 register → write 失败 → revoke
        let mut writer = FakeWriter::default();
        writer.fail_write = true;
        let mut echo = FakeEcho::default();
        let out = copy_item(&mut writer, &mut echo, &item);
        assert!(matches!(out, CopyOutcome::Failed(_)));
        assert_eq!(
            echo.log,
            vec!["echo-register", "echo-revoke"],
            "登记必须先于写剪贴板，写失败要撤销"
        );
        assert_eq!(echo.revokes, 1);
        assert_eq!(writer.log, vec!["write-text"]);

        // 成功路径：登记在写之前，且不撤销
        let mut writer = FakeWriter::default();
        let mut echo = FakeEcho::default();
        assert_eq!(
            copy_item(&mut writer, &mut echo, &item),
            CopyOutcome::Copied
        );
        assert_eq!(echo.log, vec!["echo-register"]);
        assert_eq!(echo.revokes, 0);
    }

    #[test]
    fn paste_clipboard_write_failure_reports_error_and_no_keys() {
        let item = text_item("cannot write");
        let mut writer = FakeWriter::default();
        writer.fail_write = true;
        let mut echo = FakeEcho::default();
        let mut focus = FakeFocus::new(555);
        let out = paste_item(&mut writer, &mut echo, &mut focus, 555, &item);
        assert!(matches!(out, PasteOutcome::Failed(_)));
        assert_eq!(focus.sends, 0, "写入失败不能发送粘贴键");
    }
}
