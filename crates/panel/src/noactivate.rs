//! 剪贴板面板「不抢焦点（WS_EX_NOACTIVATE）」全局键鼠钩子。
//!
//! 解决痛点：用户在浏览器弹窗、资源管理器重命名、IDE 浮层输入框或聊天框中呼出剪贴板时，
//! 面板不夺走 Windows 前台焦点，原应用的输入框绝不失焦、不消失、光标不移出；
//! 同时仍可通过低层键盘钩子完整支持全键盘导航（↑↓ / Tab / Enter / 1-9 / Esc / Space / /），
//! 并在点击面板外部时立即自动收起面板（且不吞掉用户的那次点击）。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Instant;

use eframe::egui;
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F2, VK_HOME, VK_LEFT,
    VK_MENU, VK_NEXT, VK_OEM_2, VK_OEM_COMMA, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE,
    VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_QUIT,
    WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookEvent {
    Key {
        vk: u32,
        ctrl: bool,
        shift: bool,
        alt: bool,
    },
    OutsideClick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CustomKey {
    pub vk: u32,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

static INTERCEPT_KEYS: AtomicBool = AtomicBool::new(false);
static WATCH_OUTSIDE: AtomicBool = AtomicBool::new(false);
static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);

static OPENED_AT: OnceLock<Mutex<Instant>> = OnceLock::new();
static QUEUE: OnceLock<Mutex<VecDeque<HookEvent>>> = OnceLock::new();
static EGUI_CTX: OnceLock<Mutex<Option<egui::Context>>> = OnceLock::new();
static CUSTOM_KEYS: OnceLock<Mutex<Vec<CustomKey>>> = OnceLock::new();

static SWALLOWED_VK: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

fn queue() -> &'static Mutex<VecDeque<HookEvent>> {
    QUEUE.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn push_event(ev: HookEvent) {
    if let Ok(mut q) = queue().lock() {
        q.push_back(ev);
    }
    if let Some(m) = EGUI_CTX.get() {
        if let Ok(guard) = m.lock() {
            if let Some(ctx) = guard.as_ref() {
                ctx.request_repaint();
            }
        }
    }
}

fn vk_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

/// 纯函数：判断当前按键是否应由非激活态的剪贴板面板消费（不穿透给底层原输入框）。
pub(crate) fn should_intercept_key(
    vk: u32,
    ctrl: bool,
    shift: bool,
    alt: bool,
    custom: &[CustomKey],
) -> bool {
    // Alt 组合键一律放行（确保 Alt+Tab、Alt+F4、Alt 悬浮预览等系统行为不受影响）
    if alt {
        return false;
    }
    if custom
        .iter()
        .any(|c| c.vk == vk && c.ctrl == ctrl && c.shift == shift && c.alt == alt)
    {
        return true;
    }
    if !ctrl && !shift {
        return matches!(
            vk,
            v if v == VK_UP as u32
                || v == VK_DOWN as u32
                || v == VK_LEFT as u32
                || v == VK_RIGHT as u32
                || v == VK_PRIOR as u32
                || v == VK_NEXT as u32
                || v == VK_HOME as u32
                || v == VK_END as u32
                || v == VK_TAB as u32
                || v == VK_RETURN as u32
                || v == VK_ESCAPE as u32
                || v == VK_SPACE as u32
                || v == VK_DELETE as u32
                || v == VK_F2 as u32
                || v == VK_OEM_2 as u32
                || (0x31..=0x39).contains(&v)
        );
    }
    if !ctrl && shift {
        return vk == VK_TAB as u32;
    }
    if ctrl && !shift {
        return matches!(
            vk,
            0x31..=0x39 // Ctrl+1..9 快贴
                | 0x43 // Ctrl+C 复制
                | 0x46 // Ctrl+F 搜索
                | 0x4F // Ctrl+O OCR
                | 0x50 // Ctrl+P 置顶
                | 0x54 // Ctrl+T 贴图
        ) || vk == VK_OEM_COMMA as u32;
    }
    false
}

/// 解析用户自定义快捷键字符串为 Win32 VK + 修饰键，供钩子精准拦截。
pub fn parse_custom_key(spec: &str) -> Option<CustomKey> {
    let mut ctrl = false;
    let mut shift = false;
    let mut alt = false;
    let mut vk: Option<u32> = None;
    for part in spec.split('+').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "shift" => shift = true,
            "alt" => alt = true,
            "win" | "meta" | "super" => return None,
            token => {
                vk = Some(token_to_vk(token)?);
            }
        }
    }
    Some(CustomKey {
        vk: vk?,
        ctrl,
        shift,
        alt,
    })
}

fn token_to_vk(token: &str) -> Option<u32> {
    let t = token.to_ascii_lowercase();
    let code = match t.as_str() {
        "enter" | "return" => VK_RETURN as u32,
        "esc" | "escape" => VK_ESCAPE as u32,
        "space" | "spacebar" => VK_SPACE as u32,
        "tab" => VK_TAB as u32,
        "delete" | "del" => VK_DELETE as u32,
        "backspace" => 0x08,
        "up" => VK_UP as u32,
        "down" => VK_DOWN as u32,
        "left" => VK_LEFT as u32,
        "right" => VK_RIGHT as u32,
        "home" => VK_HOME as u32,
        "end" => VK_END as u32,
        "pageup" | "pgup" => VK_PRIOR as u32,
        "pagedown" | "pgdn" => VK_NEXT as u32,
        "," | "comma" => VK_OEM_COMMA as u32,
        "/" | "slash" => VK_OEM_2 as u32,
        other if other.len() == 1 => {
            let b = other.as_bytes()[0].to_ascii_uppercase();
            if b.is_ascii_alphanumeric() {
                b as u32
            } else {
                return None;
            }
        }
        other if other.starts_with('f') => {
            let n: u32 = other[1..].parse().ok()?;
            if (1..=12).contains(&n) {
                0x70 + (n - 1)
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(code)
}

unsafe extern "system" fn ll_keyboard_proc(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if ncode >= 0 && INTERCEPT_KEYS.load(Ordering::Relaxed) {
        let info = &*(lparam as *const KBDLLHOOKSTRUCT);
        // 放行软件注入按键（如我们自己发送的 Ctrl+V 粘贴）
        if (info.flags & 0x10) == 0 {
            let vk = info.vkCode;
            let msg = wparam as u32;
            if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                let ctrl = vk_down(VK_CONTROL);
                let shift = vk_down(VK_SHIFT);
                let alt = vk_down(VK_MENU);
                let custom = CUSTOM_KEYS
                    .get()
                    .and_then(|m| m.lock().ok())
                    .map(|g| g.clone())
                    .unwrap_or_default();
                if should_intercept_key(vk, ctrl, shift, alt, &custom) {
                    if (vk as usize) < SWALLOWED_VK.len() {
                        SWALLOWED_VK[vk as usize].store(true, Ordering::Relaxed);
                    }
                    push_event(HookEvent::Key {
                        vk,
                        ctrl,
                        shift,
                        alt,
                    });
                    return 1;
                }
            } else if (msg == WM_KEYUP || msg == WM_SYSKEYUP)
                && (vk as usize) < SWALLOWED_VK.len()
                && SWALLOWED_VK[vk as usize].swap(false, Ordering::Relaxed)
            {
                return 1;
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), ncode, wparam, lparam)
}

unsafe extern "system" fn ll_mouse_proc(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if ncode >= 0 && WATCH_OUTSIDE.load(Ordering::Relaxed) {
        let msg = wparam as u32;
        if msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN || msg == WM_MBUTTONDOWN {
            let info = &*(lparam as *const MSLLHOOKSTRUCT);
            // 放行软件注入鼠标事件，且给窗口启动留 250ms 保护期
            if (info.flags & 0x01) == 0 {
                let past_grace = OPENED_AT
                    .get()
                    .and_then(|m| m.lock().ok())
                    .map(|t| t.elapsed().as_millis() > 250)
                    .unwrap_or(true);
                if past_grace && !crate::theme::point_in_own_visible_windows(info.pt.x, info.pt.y)
                {
                    push_event(HookEvent::OutsideClick);
                }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), ncode, wparam, lparam)
}

pub struct PanelHooks {
    thread: Option<JoinHandle<()>>,
}

impl PanelHooks {
    pub fn start(
        ctx: egui::Context,
        intercept_keys: bool,
        watch_outside: bool,
        custom_specs: &[&str],
    ) -> Self {
        let parsed: Vec<CustomKey> = custom_specs
            .iter()
            .filter_map(|s| parse_custom_key(s))
            .collect();
        *CUSTOM_KEYS.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap() = parsed;
        *OPENED_AT
            .get_or_init(|| Mutex::new(Instant::now()))
            .lock()
            .unwrap() = Instant::now();
        *EGUI_CTX.get_or_init(|| Mutex::new(None)).lock().unwrap() = Some(ctx);
        for slot in &SWALLOWED_VK {
            slot.store(false, Ordering::Relaxed);
        }
        INTERCEPT_KEYS.store(intercept_keys, Ordering::Relaxed);
        WATCH_OUTSIDE.store(watch_outside, Ordering::Relaxed);

        let handle = std::thread::spawn(|| unsafe {
            let tid = GetCurrentThreadId();
            HOOK_THREAD_ID.store(tid, Ordering::SeqCst);
            let hmod = GetModuleHandleW(std::ptr::null());
            let kb: HHOOK = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), hmod, 0);
            let ms: HHOOK = SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse_proc), hmod, 0);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !kb.is_null() {
                UnhookWindowsHookEx(kb);
            }
            if !ms.is_null() {
                UnhookWindowsHookEx(ms);
            }
            HOOK_THREAD_ID.store(0, Ordering::SeqCst);
        });
        Self {
            thread: Some(handle),
        }
    }

    pub fn set_intercept_keys(&self, on: bool) {
        INTERCEPT_KEYS.store(on, Ordering::Relaxed);
        if !on {
            for slot in &SWALLOWED_VK {
                slot.store(false, Ordering::Relaxed);
            }
        }
    }

    pub fn drain(&self) -> Vec<HookEvent> {
        let mut out = Vec::new();
        if let Ok(mut q) = queue().lock() {
            while let Some(ev) = q.pop_front() {
                out.push(ev);
            }
        }
        out
    }

    pub fn stop(&mut self) {
        INTERCEPT_KEYS.store(false, Ordering::Relaxed);
        WATCH_OUTSIDE.store(false, Ordering::Relaxed);
        let tid = HOOK_THREAD_ID.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for PanelHooks {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noactivate_key_filter_intercepts_navigation_and_passes_alt_and_letters() {
        let custom = [parse_custom_key("Ctrl+E").unwrap()];
        assert!(should_intercept_key(VK_DOWN as u32, false, false, false, &custom));
        assert!(should_intercept_key(VK_UP as u32, false, false, false, &custom));
        assert!(should_intercept_key(VK_TAB as u32, false, false, false, &custom));
        assert!(should_intercept_key(VK_TAB as u32, false, true, false, &custom));
        assert!(should_intercept_key(VK_RETURN as u32, false, false, false, &custom));
        assert!(should_intercept_key(VK_ESCAPE as u32, false, false, false, &custom));
        assert!(should_intercept_key(0x31, false, false, false, &custom)); // '1'
        assert!(should_intercept_key(0x46, true, false, false, &custom)); // Ctrl+F
        assert!(should_intercept_key(0x45, true, false, false, &custom)); // custom Ctrl+E

        // Alt+Tab / Alt 组合键绝不拦截
        assert!(!should_intercept_key(VK_TAB as u32, false, false, true, &custom));
        // 普通字母键不拦截
        assert!(!should_intercept_key(0x41, false, false, false, &custom)); // 'A'
    }
}
