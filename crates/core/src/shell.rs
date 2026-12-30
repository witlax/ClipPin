//! 系统外壳交互：打开文件/文件夹、选择文件夹、判断系统深浅色。
//!
//! 这些是「打磨体验」必需但和业务无关的平台细节，统一放这里，
//! 免得 panel / daemon / overlay 各写一遍 Win32。

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
    REG_DWORD,
};
use windows_sys::Win32::UI::Shell::{
    SHBrowseForFolderW, SHGetPathFromIDListW, ShellExecuteW, BIF_NEWDIALOGSTYLE,
    BIF_RETURNONLYFSDIRS, BROWSEINFOW, ILFree,
};

const SW_SHOWNORMAL: i32 = 1;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 用系统默认程序打开路径（文件夹 → 资源管理器，文件 → 关联程序）。
pub fn open_path(path: &Path) -> Result<()> {
    let operation = wide("open");
    let target = wide(&path.to_string_lossy());
    let ok = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW 失败时返回 <= 32 的错误码，而不是 0。
    if (ok as isize) <= 32 {
        bail!("系统拒绝打开: {}", path.display());
    }
    Ok(())
}

/// 使用系统默认浏览器打开 http/https 链接。
pub fn open_url(url: &str) -> Result<()> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        bail!("仅支持打开 http/https 链接");
    }
    let operation = wide("open");
    let target = wide(trimmed);
    let ok = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (ok as isize) <= 32 {
        bail!("系统拒绝打开链接: {trimmed}");
    }
    Ok(())
}

/// 弹系统文件夹选择框。取消返回 None。`owner` 传空则挂在桌面上。
pub fn pick_folder(owner: HWND, title: &str) -> Option<PathBuf> {
    let mut display = [0u16; 260];
    let mut info: BROWSEINFOW = unsafe { std::mem::zeroed() };
    info.hwndOwner = owner;
    info.pszDisplayName = display.as_mut_ptr();
    let title_w = wide(title);
    info.lpszTitle = title_w.as_ptr();
    info.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    unsafe {
        create_ole_window();
        let pidl = SHBrowseForFolderW(&info);
        if pidl.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr());
        ILFree(pidl);
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|c| *c == 0).unwrap_or(0);
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
    }
}

/// BIF_NEWDIALOGSTYLE 需要单线程套间（STA）+ OLE 初始化，否则对话框会弹不出来。
unsafe fn create_ole_window() {
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    CoInitializeEx(
        std::ptr::null(),
        (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
    );
}

/// 设置页弹「选择文件夹」时的 owner 窗口：系统对话框跟着前台窗口居中。
pub fn foreground_window() -> HWND {
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        GetForegroundWindow()
    }
}

/// 读注册表某个 DWORD 值；不存在或读失败返回 None。
fn read_dword(hive: HKEY, subkey: &str, name: &str) -> Option<u32> {
    let subkey_w = wide(subkey);
    let name_w = wide(name);
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        let opened = RegOpenKeyExW(hive, subkey_w.as_ptr(), 0, KEY_QUERY_VALUE, &mut key);
        if opened != 0 {
            return None;
        }
        let mut value: u32 = 0;
        let mut len = std::mem::size_of::<u32>() as u32;
        let mut kind: u32 = 0;
        let got = RegQueryValueExW(
            key,
            name_w.as_ptr(),
            std::ptr::null(),
            &mut kind,
            &mut value as *mut u32 as *mut u8,
            &mut len,
        );
        RegCloseKey(key);
        if got != 0 || kind != REG_DWORD {
            return None;
        }
        Some(value)
    }
}

/// 系统当前是不是浅色主题（任务栏/应用默认色）。
///
/// 读 `HKCU\...\Themes\Personalize\AppsUseLightTheme`：1 = 浅色，0 = 深色。
/// 读不到时按深色处理（Windows 11 默认）。
pub fn system_uses_light_theme() -> bool {
    read_dword(
        HKEY_CURRENT_USER,
        "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        "AppsUseLightTheme",
    )
    .map(|v| v == 1)
    .unwrap_or(false)
}

/// 根据配置里的 `theme`（`light` / `dark` / `system`）决定当前是否使用深色主题。
pub fn resolve_dark_theme(theme: &str) -> bool {
    match theme.trim().to_ascii_lowercase().as_str() {
        "light" => false,
        "dark" => true,
        _ => !system_uses_light_theme(),
    }
}

/// 读取窗口所属进程的 exe 文件名（如 `chrome.exe`、`KeePass.exe`）。
/// 跨权限进程受限或窗口无效时返回 None。
fn process_name_for_hwnd(hwnd: HWND) -> Option<String> {
    if hwnd.is_null() {
        return None;
    }
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return None;
        }
        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if proc.is_null() {
            return None;
        }
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(proc, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(proc);
        if ok == 0 || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    }
}

/// 推断当前剪贴板内容的来源应用名（优先剪贴板所有者窗口，其次前台窗口）。
pub fn clipboard_source_app() -> Option<String> {
    use windows_sys::Win32::System::DataExchange::GetClipboardOwner;
    unsafe {
        let owner = GetClipboardOwner();
        if let Some(name) = process_name_for_hwnd(owner) {
            return Some(name);
        }
        let fg = foreground_window();
        process_name_for_hwnd(fg)
    }
}

/// 从当前 exe 嵌入的图标资源（ID 1）解码 RGBA 像素，供窗口任务栏图标与顶栏标识复用。
pub fn load_exe_icon_rgba(size: i32) -> Option<(Vec<u8>, u32, u32)> {
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, DIB_RGB_COLORS,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DestroyIcon, GetIconInfo, LoadImageW, ICONINFO, IMAGE_ICON, LR_DEFAULTCOLOR,
    };

    let size = size.clamp(16, 256);
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let hicon = LoadImageW(
            hinst,
            std::ptr::without_provenance::<u16>(1),
            IMAGE_ICON,
            size,
            size,
            LR_DEFAULTCOLOR,
        );
        if hicon.is_null() {
            return None;
        }
        let mut info: ICONINFO = std::mem::zeroed();
        let ok = GetIconInfo(hicon, &mut info);
        DestroyIcon(hicon);
        if ok == 0 {
            return None;
        }
        let hbm = info.hbmColor;
        if !info.hbmMask.is_null() {
            DeleteObject(info.hbmMask);
        }
        if hbm.is_null() {
            return None;
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut bgra = vec![0u8; (size * size * 4) as usize];
        let hdc = CreateCompatibleDC(std::ptr::null_mut());
        let got = if !hdc.is_null() {
            let lines = GetDIBits(
                hdc,
                hbm,
                0,
                size as u32,
                bgra.as_mut_ptr() as *mut _,
                &mut bmi,
                DIB_RGB_COLORS,
            );
            DeleteDC(hdc);
            lines
        } else {
            0
        };
        DeleteObject(hbm);
        if got == 0 {
            return None;
        }
        let mut rgba = Vec::with_capacity(bgra.len());
        for px in bgra.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
        Some((rgba, size as u32, size as u32))
    }
}
