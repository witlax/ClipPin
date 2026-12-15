//! 面板内快捷键：把 config 里存的字符串（"Enter" / "Ctrl+C"）解析成 egui 的按键组合。
//!
//! 和全局热键（`myco_core::hotkey`，走 RegisterHotKey）不是一套东西：
//! 这里只是等窗口拿到键盘事件时对一下，所以允许「单键」和 Esc/Delete 这类键。

use eframe::egui;

#[derive(Debug, Clone, Copy)]
pub struct Binding {
    pub mods: egui::Modifiers,
    pub key: egui::Key,
}

/// 解析失败（格式不对）返回 None，调用方可以退回默认绑定。
pub fn parse(spec: &str) -> Option<Binding> {
    let mut mods = egui::Modifiers::NONE;
    let mut key: Option<egui::Key> = None;
    for part in spec.split('+').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods.ctrl = true,
            "shift" => mods.shift = true,
            "alt" => mods.alt = true,
            "win" | "super" | "meta" => mods.mac_cmd = true,
            other => {
                if key.is_some() {
                    return None;
                }
                key = key_of(other);
            }
        }
    }
    Some(Binding { mods, key: key? })
}

/// 这一帧是否按下了绑定（修饰键要完全一致，避免 Ctrl+Del 误触 Del）。
///
/// 走事件流而不是 `key_pressed`：egui 会把 Ctrl+C / Ctrl+X / Ctrl+V 折成
/// `Event::Copy` 这类语义事件，只看按键会漏；事件里带当帧的修饰键，比
/// 事后读 `i.modifiers` 也可靠（松开和按下可能挤在同一帧）。
pub fn pressed(ctx: &egui::Context, b: &Binding) -> bool {
    ctx.input(|i| {
        for ev in &i.events {
            match ev {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if *key == b.key && same_mods(*modifiers, b.mods) {
                        return true;
                    }
                }
                egui::Event::Copy => {
                    if b.key == egui::Key::C && same_mods(bare_ctrl(), b.mods) {
                        return true;
                    }
                }
                egui::Event::Cut => {
                    if b.key == egui::Key::X && same_mods(bare_ctrl(), b.mods) {
                        return true;
                    }
                }
                egui::Event::Paste(_) => {
                    if b.key == egui::Key::V && same_mods(bare_ctrl(), b.mods) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    })
}

fn bare_ctrl() -> egui::Modifiers {
    let mut m = egui::Modifiers::NONE;
    m.ctrl = true;
    m
}

fn same_mods(a: egui::Modifiers, b: egui::Modifiers) -> bool {
    a.ctrl == b.ctrl && a.shift == b.shift && a.alt == b.alt && a.mac_cmd == b.mac_cmd
}

fn key_of(name: &str) -> Option<egui::Key> {
    use egui::Key::*;
    if name.len() == 1 {
        let c = name.chars().next()?.to_ascii_uppercase();
        return Some(match c {
            'A' => A, 'B' => B, 'C' => C, 'D' => D, 'E' => E, 'F' => F, 'G' => G, 'H' => H,
            'I' => I, 'J' => J, 'K' => K, 'L' => L, 'M' => M, 'N' => N, 'O' => O, 'P' => P,
            'Q' => Q, 'R' => R, 'S' => S, 'T' => T, 'U' => U, 'V' => V, 'W' => W, 'X' => X,
            'Y' => Y, 'Z' => Z,
            '0' => Num0, '1' => Num1, '2' => Num2, '3' => Num3, '4' => Num4,
            '5' => Num5, '6' => Num6, '7' => Num7, '8' => Num8, '9' => Num9,
            _ => return None,
        });
    }
    Some(match name {
        "space" => Space,
        "enter" | "return" => Enter,
        "tab" => Tab,
        "delete" | "del" => Delete,
        "backspace" => Backspace,
        "esc" | "escape" => Escape,
        "home" => Home,
        "end" => End,
        "left" => ArrowLeft,
        "up" => ArrowUp,
        "right" => ArrowRight,
        "down" => ArrowDown,
        _ => {
            let n = name.strip_prefix('f')?.parse::<u8>().ok()?;
            match n {
                1 => F1, 2 => F2, 3 => F3, 4 => F4, 5 => F5, 6 => F6,
                7 => F7, 8 => F8, 9 => F9, 10 => F10, 11 => F11, 12 => F12,
                _ => return None,
            }
        }
    })
}
