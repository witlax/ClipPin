//! 极简热键解析：只支持 Ctrl/Shift/Alt/Win + A-Z / 0-9 / F1-F12。

pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const MOD_NOREPEAT: u32 = 0x4000;

/// 返回 (修饰键, 虚拟键码)。解析失败时返回 None。
pub fn parse(spec: &str) -> Option<(u32, u32)> {
    let mut mods = 0u32;
    let mut key: Option<u32> = None;

    for part in spec.split('+').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "shift" => mods |= MOD_SHIFT,
            "alt" => mods |= MOD_ALT,
            "win" | "super" | "meta" => mods |= MOD_WIN,
            other => {
                if key.is_some() {
                    return None;
                }
                key = parse_key(other);
            }
        }
    }

    key.map(|k| (mods, k))
}

fn parse_key(s: &str) -> Option<u32> {
    if s.len() == 1 {
        let c = s.chars().next()?.to_ascii_uppercase();
        if c.is_ascii_alphanumeric() {
            return Some(c as u32);
        }
    }
    if let Some(n) = s.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=12).contains(&n) {
            return Some(0x70 + n - 1);
        }
    }
    match s {
        "space" => Some(0x20),
        "enter" | "return" => Some(0x0D),
        "tab" => Some(0x09),
        "delete" | "del" => Some(0x2E),
        "insert" | "ins" => Some(0x2D),
        "esc" | "escape" => Some(0x1B),
        "backspace" => Some(0x08),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        "left" => Some(0x25),
        "up" => Some(0x26),
        "right" => Some(0x27),
        "down" => Some(0x28),
        _ => None,
    }
}

/// 试探性注册一次，立刻释放。用来判断某个组合键此刻是否被别的程序占着。
///
/// `id` 只是本进程内的临时编号，取值范围避开 daemon 真正用的 1/2。
pub fn probe(spec: &str) -> Result<(), String> {
    let Some((mods, vk)) = parse(spec) else {
        return Err("格式不对（例：Ctrl+Shift+V）".to_owned());
    };
    if mods == 0 {
        return Err("必须带至少一个修饰键".to_owned());
    }
    unsafe {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            RegisterHotKey, UnregisterHotKey,
        };
        let id = 0xC000 + (std::process::id() % 0x1000) as i32;
        if RegisterHotKey(std::ptr::null_mut(), id, mods | MOD_NOREPEAT, vk) == 0 {
            return Err("已被其他程序占用".to_owned());
        }
        UnregisterHotKey(std::ptr::null_mut(), id);
    }
    Ok(())
}

/// 面板内快捷键的宽松校验：允许不带修饰键（Enter / Delete / Esc 这类单键）。
pub fn valid_loose(spec: &str) -> bool {
    parse(spec).is_some() && !spec.trim().is_empty()
}
