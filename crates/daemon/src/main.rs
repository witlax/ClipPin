#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 常驻进程：托盘、全局热键、剪贴板监听、写库，以及所有 IPC 命令的落点。
//!
//! 设计约束：
//! - 不引入 async runtime，所有线程空闲时阻塞在 recv / GetMessage / accept 上，空闲 CPU ≈ 0。
//! - 面板、覆盖层、贴图都是独立进程，daemon 只负责拉起它们，自己不画 UI。
//! - 跨进程只传短命令（命名管道 + postcard），图片一律走文件路径。

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, MutexGuard, OnceLock};

use anyhow::{bail, Context, Result};
use myco_core::config::Config;
use myco_core::db::Store;
use myco_core::hotkey;
use myco_core::ipc::{self, Request, Response};
use myco_core::model::ItemKind;
use myco_core::{autostart, clipboard, paths, sensitive, shell};

use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS_NAME: &str = "MycoDaemonWindow";
const WINDOW_TITLE: &str = "PickBoard";
const MUTEX_NAME: &str = "Global\\myco-daemon-single-instance";

const WM_CLIPBOARDUPDATE: u32 = 0x031D;
const WM_HOTKEY: u32 = 0x0312;
const WM_TRAY: u32 = WM_APP + 1;
const WM_OPEN: u32 = WM_APP + 2;
const WM_IPC_RELOAD: u32 = WM_APP + 3;
const WM_IPC_QUIT: u32 = WM_APP + 4;
const WM_IPC_NOTIFY: u32 = WM_APP + 5;

const HOTKEY_PANEL: i32 = 1;
const HOTKEY_CAPTURE: i32 = 2;
const HOTKEY_SEARCH: i32 = 3;

/// 面板刚写进剪贴板的内容指纹（hash + 开头文本 + 时间戳），
/// 下一次 `WM_CLIPBOARDUPDATE` 若命中就吞掉：既不新建条目，也不把自己顶到最前。
static ECHO: OnceLock<Mutex<Vec<(String, String, i64)>>> = OnceLock::new();
/// 上次清理孤儿文件的时间。
static LAST_SWEEP: AtomicIsize = AtomicIsize::new(0);

const MENU_OPEN: usize = 1;
const MENU_PAUSE: usize = 2;
const MENU_EXIT: usize = 3;
const MENU_CAPTURE: usize = 4;
const MENU_SETTINGS: usize = 5;
const MENU_SHOT_DIR: usize = 6;

enum ClipEvent {
    Text(String),
    Files(Vec<String>),
    Image((Vec<u8>, u32, u32)),
}

static TX: OnceLock<Sender<ClipEvent>> = OnceLock::new();
static CONFIG: OnceLock<Mutex<Config>> = OnceLock::new();
static PAUSED: AtomicBool = AtomicBool::new(false);
/// 主窗口句柄，给 IPC 线程 post 消息用。
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
/// IPC 线程自己的数据库连接（WAL 下多连接读写不互斥）。
static IPC_STORE: OnceLock<Mutex<Store>> = OnceLock::new();
/// 待显示的托盘气泡（标题、正文、点击后要打开的路径）。
static PENDING_NOTIFY: OnceLock<Mutex<Option<(String, String, Option<String>)>>> = OnceLock::new();
/// 上一次气泡要打开的路径，`NIN_BALLOONUSERCLICK` 时用。
static LAST_NOTIFY_PATH: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn zero<T>() -> T {
    unsafe { std::mem::zeroed() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn main() -> Result<()> {
    let _ = paths::ensure_dirs();

    // 单实例：先抢互斥体，再把已有窗口叫起来。
    let mutex_name = wide(MUTEX_NAME);
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 1, mutex_name.as_ptr()) };
    if mutex == zero() {
        bail!("CreateMutexW 失败");
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        let class = wide(CLASS_NAME);
        let hwnd = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
        if hwnd != zero() {
            unsafe { PostMessageW(hwnd, WM_OPEN, 0, 0) };
        }
        return Ok(());
    }

    let config = Config::load();
    let _ = config.save();
    let _ = CONFIG.set(Mutex::new(config.clone()));

    // 启动项跟配置对齐：用户在别处关掉过、或换了 exe 位置，都顺手修正。
    match autostart::sync(config.start_with_windows) {
        Ok(()) => log_line(if config.start_with_windows {
            "已写入开机自启"
        } else {
            "已清除开机自启"
        }),
        Err(err) => log_line(&format!("开机自启同步失败: {err}")),
    }

    let store = Store::open(&paths::db_path())?;
    let (tx, rx) = mpsc::channel::<ClipEvent>();
    let _ = TX.set(tx);
    spawn_writer(store, rx);

    cleanup_incoming();
    // IPC 服务线程：面板/覆盖层/贴图都通过它跟 daemon 说话。
    ipc::serve(handle_request);

    unsafe { run_message_loop(&config) }
}

/// 读当前配置（配置可能被设置页改过）。
fn current_config() -> Config {
    CONFIG
        .get()
        .and_then(|m| m.lock().ok().map(|c| c.clone()))
        .unwrap_or_default()
}

fn store() -> Result<MutexGuard<'static, Store>> {
    if IPC_STORE.get().is_none() {
        let store = Store::open(&paths::db_path())?;
        let _ = IPC_STORE.set(Mutex::new(store));
    }
    let holder = IPC_STORE.get().context("数据库未就绪")?;
    holder.lock().map_err(|_| anyhow::anyhow!("数据库锁被污染"))
}

// ------------------------------------------------------------------ IPC

fn handle_request(request: Request) -> Response {
    match handle_inner(request) {
        Ok(()) => Response::Ok,
        Err(err) => {
            log_line(&format!("IPC 处理失败: {err:#}"));
            Response::Err(format!("{err:#}"))
        }
    }
}

fn handle_inner(request: Request) -> Result<()> {
    match request {
        Request::Ping => Ok(()),
        Request::OpenPanel => {
            spawn_panel(&[]);
            Ok(())
        }
        Request::OpenSettings => {
            spawn_panel(&["--settings"]);
            Ok(())
        }
        Request::StartCapture => {
            spawn_overlay();
            Ok(())
        }
        Request::SaveImage {
            png_path,
            width,
            height,
        } => save_incoming(&png_path, width, height),
        Request::TogglePin(id) => store()?.toggle_pin(id),
        Request::Delete(id) => store()?.delete(id).map(|_| ()),
        Request::ClearUnpinned => store()?.clear_unpinned().map(|_| ()),
        Request::DeleteMany { ids } => store()?.delete_many(&ids).map(|_| ()),
        Request::ClearBefore { ts } => store()?.clear_before(ts).map(|_| ()),
        Request::Echo { hash, head } => {
            let list = ECHO.get_or_init(|| Mutex::new(Vec::new()));
            if let Ok(mut list) = list.lock() {
                list.push((hash, head, myco_core::db::now_ts()));
                // 只留最近几条，防止面板崩掉前连发把人顶爆
                let len = list.len();
                if len > 8 {
                    list.drain(..len - 8);
                }
            }
            Ok(())
        }
        Request::ReloadConfig => {
            post(WM_IPC_RELOAD);
            Ok(())
        }
        Request::Notify {
            title,
            text,
            open_path,
        } => {
            *PENDING_NOTIFY
                .get_or_init(|| Mutex::new(None))
                .lock()
                .map_err(|_| anyhow::anyhow!("通知队列锁异常"))? =
                Some((title, text, open_path));
            post(WM_IPC_NOTIFY);
            Ok(())
        }
        Request::Shutdown => {
            post(WM_IPC_QUIT);
            Ok(())
        }
    }
}

fn post(message: u32) {
    let hwnd = MAIN_HWND.load(Ordering::Relaxed) as HWND;
    if !hwnd.is_null() {
        unsafe { PostMessageW(hwnd, message, 0, 0) };
    }
}

/// 覆盖层截完图会把 PNG 写在 incoming 里，这里算指纹、搬进 blobs、入库、删临时文件。
fn save_incoming(png_path: &str, width: u32, height: u32) -> Result<()> {
    let png = std::fs::read(png_path).context("读不到覆盖层给的图片")?;
    if png.is_empty() {
        bail!("图片是空的");
    }
    if current_config().store_images {
        let guard = store()?;
        store_image(&guard, png, width, height)?;
    }
    let _ = std::fs::remove_file(png_path);
    Ok(())
}

/// 入库前统一处理：超长边降采样 → 落 blobs → 写 items。
///
/// 只动历史库，不动用户主动保存的文件（保存要原图）。
fn store_image(store: &Store, png: Vec<u8>, width: u32, height: u32) -> Result<()> {
    let max_px = current_config().image_max_px;
    let (png, w, h) = match myco_core::image_util::limit_png(&png, max_px) {
        Some((small, nw, nh)) => (small, nw, nh),
        None => (png, width, height),
    };
    let stored = save_blob(&png).context("存 blobs 失败")?;
    store.insert_image(&png, &stored, w, h)
}

fn spawn_panel(extra: &[&str]) {
    let panel = paths::sibling_exe("myco-panel");
    if !panel.exists() {
        log_line("找不到 myco-panel.exe");
        return;
    }
    let foreground = unsafe { GetForegroundWindow() };
    let mut cmd = std::process::Command::new(panel);
    if !extra.contains(&"--settings") {
        cmd.arg("--focus").arg((foreground as isize).to_string());
    }
    for arg in extra {
        cmd.arg(arg);
    }
    let _ = cmd.spawn();
}

fn spawn_overlay() {
    let overlay = paths::sibling_exe("myco-overlay");
    if !overlay.exists() {
        log_line("找不到 myco-overlay.exe");
        return;
    }
    // 复制面板之前先把焦点还回去时用不到它，覆盖层自己会抢前台。
    let _ = std::process::Command::new(overlay).spawn();
}

/// 上次异常退出可能留下没消费完的临时图。
fn cleanup_incoming() {
    let dir = paths::incoming_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let _ = std::fs::remove_file(entry.path());
    }
}

// ------------------------------------------------------------------ 写库线程

fn spawn_writer(store: Store, rx: mpsc::Receiver<ClipEvent>) {
    std::thread::Builder::new()
        .name("myco-writer".into())
        .spawn(move || {
            while let Ok(event) = rx.recv() {
                match event {
                    ClipEvent::Text(text) => {
                        let max_kb = current_config().max_text_kb;
                        let capped = truncate_utf8(&text, max_kb * 1024);
                        if !capped.is_empty() {
                            let _ = store.insert_text(ItemKind::Text, capped, None);
                        }
                    }
                    ClipEvent::Files(files) => {
                        let _ = store.insert_files(&files, None);
                    }
                    ClipEvent::Image((png, width, height)) => {
                        if let Err(err) = store_image(&store, png, width, height) {
                            log_line(&format!("图片入库失败: {err:#}"));
                        }
                    }
                }
                let cfg = current_config();
                let _ = store.prune(cfg.max_items, cfg.max_days);
                let now = myco_core::db::now_ts();
                if now - LAST_SWEEP.load(Ordering::Relaxed) as i64 > 600 {
                    sweep_orphans(&store);
                }
            }
        })
        .ok();
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// 清掉库里已经没有引用的图片与缩略图。
///
/// 删条目 / 淘汰 / 清空都只动数据库，文件会攒下来——一张 4K 截图几 MB，
/// 几百条历史就能吃掉几个 G。这里按「blobs 文件名 = hash、thumbs 文件名 = 同 hash」对齐，
/// 顺手把两处孤儿一起收掉。两分钟内刚写的文件跳过，避免误删正在生成的缩略图。
fn sweep_orphans(store: &Store) {
    let now = myco_core::db::now_ts();
    LAST_SWEEP.store(now as isize, Ordering::Relaxed);

    let mut alive: std::collections::HashSet<String> = std::collections::HashSet::new();
    for path in store.blob_paths() {
        if let Some(stem) = std::path::Path::new(&path).file_stem() {
            alive.insert(stem.to_string_lossy().into_owned());
        }
    }

    let mut removed = 0usize;
    for dir in [paths::blobs_dir(), paths::data_dir().join("thumbs")] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
                continue;
            };
            if alive.contains(&stem) {
                continue;
            }
            let fresh = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| (now - d.as_secs() as i64) < 120)
                .unwrap_or(false);
            if fresh {
                continue;
            }
            if std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    if removed > 0 {
        log_line(&format!("清理了 {removed} 个无引用的图片文件"));
    }
}

/// 图片落盘到 `%APPDATA%\myco\blobs\<像素指纹>.png`，同名直接复用。
fn save_blob(png: &[u8]) -> Option<String> {
    let hash = myco_core::image_util::png_fingerprint(png)
        .unwrap_or_else(|| myco_core::hash::content_hash("image", png));
    let path = paths::blob_path(&format!("{hash}.png"));
    if !path.exists() {
        std::fs::create_dir_all(paths::blobs_dir()).ok()?;
        std::fs::write(&path, png).ok()?;
    }
    Some(path.to_string_lossy().into_owned())
}

// ------------------------------------------------------------------ 消息循环

unsafe fn run_message_loop(config: &Config) -> Result<()> {
    let instance = GetModuleHandleW(std::ptr::null());

    let mut wc: WNDCLASSW = zero();
    wc.lpfnWndProc = Some(wndproc);
    wc.hInstance = instance;
    wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
    wc.hIcon = app_icon();

    let class_name = wide(CLASS_NAME);
    wc.lpszClassName = class_name.as_ptr();
    if RegisterClassW(&wc) == 0 && GetLastError() != 1410 {
        bail!("RegisterClassW 失败: {}", GetLastError());
    }

    let title = wide(WINDOW_TITLE);
    let hwnd = CreateWindowExW(
        0,
        class_name.as_ptr(),
        title.as_ptr(),
        0,
        0,
        0,
        0,
        0,
        zero(),
        zero(),
        instance,
        std::ptr::null(),
    );
    if hwnd == zero() {
        bail!("CreateWindowExW 失败: {}", GetLastError());
    }
    MAIN_HWND.store(hwnd as isize, Ordering::Relaxed);

    AddClipboardFormatListener(hwnd);
    register_hotkeys(hwnd, config);
    add_tray(hwnd);
    log_line("daemon 就绪");

    let mut msg: MSG = zero();
    while GetMessageW(&mut msg, zero(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    Ok(())
}

unsafe fn register_hotkeys(hwnd: HWND, config: &Config) {
    let (mods, vk) = hotkey::parse(&config.hotkey).unwrap_or((hotkey::MOD_CONTROL | hotkey::MOD_SHIFT, 'V' as u32));
    if RegisterHotKey(hwnd, HOTKEY_PANEL, mods | hotkey::MOD_NOREPEAT, vk) == 0 {
        log_line("面板热键注册失败，可能已被占用");
    }
    let (mods, vk) = hotkey::parse(&config.capture_hotkey)
        .unwrap_or((hotkey::MOD_CONTROL | hotkey::MOD_SHIFT, 'A' as u32));
    if RegisterHotKey(hwnd, HOTKEY_CAPTURE, mods | hotkey::MOD_NOREPEAT, vk) == 0 {
        log_line("截图热键注册失败，可能已被占用");
    }
    let (mods, vk) = hotkey::parse(&config.search_hotkey)
        .unwrap_or((hotkey::MOD_CONTROL | hotkey::MOD_SHIFT, 'F' as u32));
    if RegisterHotKey(hwnd, HOTKEY_SEARCH, mods | hotkey::MOD_NOREPEAT, vk) == 0 {
        log_line("搜索热键注册失败，可能已被占用");
    }
}

unsafe fn reload_hotkeys(hwnd: HWND) {
    UnregisterHotKey(hwnd, HOTKEY_PANEL);
    UnregisterHotKey(hwnd, HOTKEY_CAPTURE);
    UnregisterHotKey(hwnd, HOTKEY_SEARCH);
    let config = current_config();
    if let Some(holder) = CONFIG.get() {
        if let Ok(mut current) = holder.lock() {
            *current = config.clone();
        }
    }
    register_hotkeys(hwnd, &config);
    // 启动项也跟配置对齐一次，防止用户手动改了注册表后状态错位。
    if let Err(err) = autostart::sync(config.start_with_windows) {
        log_line(&format!("重载开机自启失败: {err}"));
    }
    log_line("配置已重载");
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            if !PAUSED.load(Ordering::Relaxed) {
                on_clipboard_update();
            }
            0
        }
        WM_HOTKEY => {
            match wparam as i32 {
                HOTKEY_PANEL => spawn_panel(&[]),
                HOTKEY_CAPTURE => spawn_overlay(),
                // 呼出面板的同时把搜索框撑开并聚焦，省一次点击
                HOTKEY_SEARCH => spawn_panel(&["--search"]),
                _ => {}
            }
            0
        }
        WM_TRAY => {
            match lparam as u32 {
                WM_LBUTTONUP => spawn_panel(&[]),
                WM_RBUTTONUP => show_menu(hwnd),
                1029 => {
                    // NIN_BALLOONUSERCLICK：点气泡 → 打开刚才保存的文件/目录
                    open_last_notify_target();
                }
                _ => {}
            }
            0
        }
        WM_IPC_NOTIFY => {
            show_pending_notify(hwnd);
            0
        }
        WM_COMMAND => {
            match (wparam & 0xFFFF) as usize {
                MENU_OPEN => spawn_panel(&[]),
                MENU_CAPTURE => spawn_overlay(),
                MENU_SETTINGS => spawn_panel(&["--settings"]),
                MENU_SHOT_DIR => {
                    let dir = current_config().save_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    if let Err(err) = shell::open_path(&dir) {
                        log_line(&format!("打开截图目录失败: {err}"));
                    }
                }
                MENU_PAUSE => {
                    let now = !PAUSED.load(Ordering::Relaxed);
                    PAUSED.store(now, Ordering::Relaxed);
                }
                MENU_EXIT => {
                    DestroyWindow(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_IPC_RELOAD => {
            reload_hotkeys(hwnd);
            0
        }
        WM_IPC_QUIT => {
            DestroyWindow(hwnd);
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            RemoveClipboardFormatListener(hwnd);
            UnregisterHotKey(hwnd, HOTKEY_PANEL);
            UnregisterHotKey(hwnd, HOTKEY_CAPTURE);
            remove_tray(hwnd);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn on_clipboard_update() {
    let config = current_config();
    if clipboard::has_files() {
        if let Some(files) = clipboard::read_files() {
            let joined = files.join("\n");
            let hash = myco_core::hash::content_hash("files", joined.as_bytes());
            if eat_echo(&hash, &joined) {
                return;
            }
            send(ClipEvent::Files(files));
            return;
        }
    }
    if config.store_images && clipboard::has_image() {
        if let Some(image) = clipboard::read_image_png() {
            let hash = myco_core::image_util::png_fingerprint(&image.0)
                .unwrap_or_else(|| myco_core::hash::content_hash("image", &image.0));
            if eat_echo(&hash, "") {
                return;
            }
            send(ClipEvent::Image(image));
            return;
        }
    }
    // 网页 / Word / 飞书复制都会同时带 HTML 或 RTF，
    // 直接读 CF_UNICODETEXT 常拿到被压平或截断的一段，优先用富文本抽出来的纯文本。
    let text = clipboard::read_rich_text().or_else(clipboard::read_text);
    if let Some(text) = text {
        if !text.is_empty() {
            let hash = myco_core::hash::content_hash("text", text.as_bytes());
            if eat_echo(&hash, &text) {
                return;
            }
            if let Some(kind) = sensitive::classify(&text) {
                if config.skip_sensitive {
                    log_line(&format!("跳过疑似{kind}内容，未入库"));
                    return;
                }
            }
            send(ClipEvent::Text(text));
        }
    }
}

/// 这条剪贴板内容是不是「我们自己刚写进去的」。
///
/// 命中就把该指纹从队列里摘掉（一次写入只吞一次事件），返回 true 让调用方直接 return。
fn eat_echo(hash: &str, text: &str) -> bool {
    let Some(list) = ECHO.get() else {
        return false;
    };
    let Ok(mut list) = list.lock() else {
        return false;
    };
    let now = myco_core::db::now_ts();
    // 超过 30 秒的指纹直接作废：用户可能在面板里点了复制又没粘贴，别让它误吞后面的真实复制
    list.retain(|(_, _, ts)| now - ts < 30);
    let head = normalize_head(text);
    let mut hit = None;
    for (i, (h, saved, _)) in list.iter().enumerate() {
        let same_hash = !h.is_empty() && h == hash;
        // 系统可能对我们的写法做微小改写（CRLF、尾部换行），前缀一致也算命中
        let same_head = !head.is_empty() && !saved.is_empty() && normalize_head(saved) == head;
        if same_hash || same_head {
            hit = Some(i);
            break;
        }
    }
    if let Some(i) = hit {
        list.remove(i);
        true
    } else {
        false
    }
}

/// 只留前 96 个字符、去掉 \r、折掉连续空白，用来做「容易对上」的指纹。
fn normalize_head(text: &str) -> String {
    text.chars()
        .filter(|c| *c != '\r')
        .take(96)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn send(event: ClipEvent) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(event);
    }
}

/// exe 里嵌的资源图标（见 build.rs），拿不到就退回系统默认。
unsafe fn app_icon() -> HICON {
    let instance = GetModuleHandleW(std::ptr::null());
    let icon = LoadIconW(instance, 1 as *const u16);
    if icon.is_null() {
        LoadIconW(std::ptr::null_mut(), IDI_APPLICATION)
    } else {
        icon
    }
}

unsafe fn add_tray(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = zero();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = app_icon();

    let tip = wide("PickBoard · 剪贴板 + 截图");
    let n = tip.len().saturating_sub(1).min(nid.szTip.len() - 1);
    nid.szTip[..n].copy_from_slice(&tip[..n]);

    Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn remove_tray(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = zero();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    Shell_NotifyIconW(NIM_DELETE, &nid);
}

/// 把字符串按 UTF-16 拷进 NOTIFYICONDATAW 的定长数组，保证带结尾 0。
fn copy_utf16(dest: &mut [u16], text: &str) {
    let wide: Vec<u16> = text.encode_utf16().take(dest.len() - 1).collect();
    dest[..wide.len()].copy_from_slice(&wide);
    dest[wide.len()] = 0;
}

/// 托盘气泡提示（Windows 11 会变成系统通知，短文本即可）。
unsafe fn balloon(hwnd: HWND, title: &str, text: &str) {
    let mut nid: NOTIFYICONDATAW = zero();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_INFO;
    nid.dwInfoFlags = NIIF_INFO;
    copy_utf16(&mut nid.szInfo, text);
    copy_utf16(&mut nid.szInfoTitle, title);
    Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn show_pending_notify(hwnd: HWND) {
    let Some(queue) = PENDING_NOTIFY.get() else {
        return;
    };
    let Ok(mut slot) = queue.lock() else { return };
    let Some((title, text, open_path)) = slot.take() else {
        return;
    };
    if let Some(path) = &open_path {
        if let Ok(mut last) = LAST_NOTIFY_PATH
            .get_or_init(|| Mutex::new(None))
            .lock()
        {
            *last = Some(path.clone());
        }
    }
    balloon(hwnd, &title, &text);
}

/// 点气泡后的动作：有路径就打开，没有就把面板叫出来。
fn open_last_notify_target() {
    let target = LAST_NOTIFY_PATH
        .get()
        .and_then(|m| m.lock().ok().and_then(|mut last| last.take()));
    match target {
        Some(path) => {
            if let Err(err) = shell::open_path(std::path::Path::new(&path)) {
                log_line(&format!("打开通知目标失败: {err}"));
            }
        }
        None => spawn_panel(&[]),
    }
}

unsafe fn show_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu == zero() {
        return;
    }
    append_menu(menu, MENU_OPEN, "打开历史面板");
    append_menu(menu, MENU_CAPTURE, "截图");
    append_menu(menu, MENU_SETTINGS, "设置...");
    append_menu(menu, MENU_SHOT_DIR, "打开截图目录");
    let pause_text = if PAUSED.load(Ordering::Relaxed) {
        "继续记录"
    } else {
        "暂停记录"
    };
    append_menu(menu, MENU_PAUSE, pause_text);
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    append_menu(menu, MENU_EXIT, "退出");

    let mut pt: POINT = zero();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
}

unsafe fn append_menu(menu: HMENU, id: usize, text: &str) {
    let text = wide(text);
    AppendMenuW(menu, MF_STRING, id, text.as_ptr());
}

pub fn log_line(message: &str) {
    use std::io::Write;
    let path = paths::log_path();
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "[{}] {}", myco_core::db::now_ts(), message);
    }
}
