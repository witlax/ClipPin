//! 开机自启：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 下的一个值。
//!
//! 用 HKCU 而不是 HKLM 是因为不需要提权；启动项里写的是带引号的绝对路径，
//! 系统登录后在用户会话里拉起 daemon。

use std::path::Path;

use anyhow::{Context, Result};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "ClipPin";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 打开 Run 键（读 + 写）。
fn open_run_key() -> Result<HKEY> {
    let subkey = wide(RUN_KEY);
    let mut key: HKEY = std::ptr::null_mut();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            &mut key,
        )
    };
    if status != 0 {
        anyhow::bail!("打开注册表 Run 键失败 (code {status})");
    }
    Ok(key)
}

/// 读当前写入的启动命令；没有这个值返回 None。
pub fn current_command() -> Option<String> {
    let subkey = wide(RUN_KEY);
    let name = wide(VALUE_NAME);
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        ) != 0
        {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        let mut kind: u32 = 0;
        let got = RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            buf.as_mut_ptr() as *mut u8,
            &mut len,
        );
        RegCloseKey(key);
        if got != 0 || kind != REG_SZ {
            return None;
        }
        let chars = (len as usize / 2).min(buf.len());
        let end = buf[..chars].iter().position(|c| *c == 0).unwrap_or(chars);
        if end == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

pub fn is_enabled() -> bool {
    current_command().is_some()
}

/// 写入 / 删除启动项。`exe` 是 clippin-daemon.exe 的完整路径。
pub fn set_enabled(enable: bool, exe: &Path) -> Result<()> {
    let key = open_run_key()?;
    let name = wide(VALUE_NAME);
    unsafe {
        if !enable {
            // 不存在时删除会返回 ERROR_FILE_NOT_FOUND(2)，视作成功。
            RegDeleteValueW(key, name.as_ptr());
            RegCloseKey(key);
            return Ok(());
        }
        let command = format!("\"{}\"", exe.display());
        let mut data: Vec<u16> = command.encode_utf16().collect();
        data.push(0);
        let bytes = data.len() * std::mem::size_of::<u16>();
        let status = RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            REG_SZ,
            data.as_ptr() as *const u8,
            bytes as u32,
        );
        RegCloseKey(key);
        if status != 0 {
            anyhow::bail!("写注册表失败 (code {status})");
        }
    }
    Ok(())
}

/// 让启动项与实际状态对齐（设置页保存时、daemon 启动时都调用一次）。
pub fn sync(wanted: bool) -> Result<()> {
    let exe = crate::paths::sibling_exe("clippin-daemon");
    if !exe.exists() {
        anyhow::bail!("找不到 clippin-daemon.exe");
    }
    let exe = exe.canonicalize().context("解析 daemon 路径失败")?;
    // canonicalize 在 Windows 上会给出 \\?\ 前缀的 verbatim 路径，
    // 直接塞进 Run 键有的环境拉不起来，这里去掉。
    let cleaned = exe.to_string_lossy();
    let cleaned = cleaned.strip_prefix(r"\\?\").unwrap_or(&cleaned);
    set_enabled(wanted, Path::new(cleaned))
}
