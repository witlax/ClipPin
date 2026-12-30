#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 常驻进程：托盘、全局热键、剪贴板监听、写库，以及所有 IPC 命令的落点。
//!
//! 设计约束：
//! - 不引入 async runtime，所有线程空闲时阻塞在 recv / GetMessage / accept 上，空闲 CPU ≈ 0。
//! - 面板、覆盖层、贴图都是独立进程，daemon 只负责拉起它们，自己不画 UI。
//! - 跨进程只传短命令（命名管道 + postcard），图片一律走文件路径。

mod cleanup;
mod config_service;
mod history;
mod image_worker;
mod incoming;

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};

use anyhow::{bail, Context, Result};
use clippin_core::config::Config;
use clippin_core::db::Store;
use clippin_core::hotkey;
use clippin_core::i18n::{self, is_en, tr};
use clippin_core::ipc::{self, Request, Response};
use clippin_core::{autostart, clipboard, paths, sensitive, shell};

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

const CLASS_NAME: &str = "ClipPinDaemonWindow";
const WINDOW_TITLE: &str = "ClipPin";
const MUTEX_NAME: &str = "Global\\clippin-daemon-single-instance";

const WM_CLIPBOARDUPDATE: u32 = 0x031D;
const WM_HOTKEY: u32 = 0x0312;
const WM_TRAY: u32 = WM_APP + 1;
const WM_OPEN: u32 = WM_APP + 2;
const WM_IPC_RELOAD: u32 = WM_APP + 3;
const WM_IPC_QUIT: u32 = WM_APP + 4;
const WM_IPC_NOTIFY: u32 = WM_APP + 5;
const WM_IPC_APPLY_CONFIG: u32 = WM_APP + 6;

const HOTKEY_PANEL: i32 = 1;
const HOTKEY_CAPTURE: i32 = 2;
const HOTKEY_SEARCH: i32 = 3;

/// 面板刚写进剪贴板的内容指纹（hash + 全文 + 过期时间），
/// 下一次 `WM_CLIPBOARDUPDATE` 若精确命中就吞掉：既不新建条目，也不把自己顶到最前。
static ECHO: OnceLock<Mutex<EchoStore>> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
struct EchoEntry {
    hash: String,
    text: String,
    expires: i64,
}

#[derive(Debug, Default)]
struct EchoStore {
    entries: Vec<EchoEntry>,
}

impl EchoStore {
    const TTL_SECS: i64 = 30;

    fn prune(&mut self, now: i64) {
        self.entries.retain(|entry| entry.expires > now);
    }

    /// 先登记；不存在有效指纹时不登记。
    fn register(&mut self, hash: &str, text: &str, now: i64) {
        self.prune(now);
        let hash = hash.trim().to_owned();
        let text = normalize_echo_text(text);
        if hash.is_empty() && text.is_empty() {
            return;
        }
        self.entries.push(EchoEntry {
            hash,
            text,
            expires: now + Self::TTL_SECS,
        });
        // 只留最近 8 条，防止异常客户端连发把列表顶爆
        let len = self.entries.len();
        if len > 8 {
            self.entries.drain(..len - 8);
        }
    }

    /// 撤销预先登记的回声（写剪贴板失败时调用）；返回是否真的撤销了。
    fn revoke(&mut self, hash: &str, text: &str) -> bool {
        let hash = hash.trim();
        let text = normalize_echo_text(text);
        if let Some(pos) = self
            .entries
            .iter()
            .position(|entry| echo_matches(entry, hash, &text))
        {
            self.entries.remove(pos);
            true
        } else {
            false
        }
    }

    /// 一次写入只吞一次；精确匹配（hash 相同，或全文规范化后完全相同）。
    fn consume(&mut self, hash: &str, text: &str, now: i64) -> bool {
        self.prune(now);
        let hash = hash.trim();
        let text = normalize_echo_text(text);
        if let Some(pos) = self
            .entries
            .iter()
            .position(|entry| echo_matches(entry, hash, &text))
        {
            self.entries.remove(pos);
            true
        } else {
            false
        }
    }
}

/// 只做系统可能施加的等价改写（统一换行、去尾部空白）；不截断成前缀，避免吞掉真实复制。
fn normalize_echo_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim_end()
        .to_owned()
}

fn echo_matches(entry: &EchoEntry, hash: &str, normalized_text: &str) -> bool {
    let hash_hit = !entry.hash.is_empty() && !hash.is_empty() && entry.hash == hash;
    let text_hit = !entry.text.is_empty() && entry.text == normalized_text;
    hash_hit || text_hit
}
/// 上次清理孤儿文件的时间。
static LAST_SWEEP: AtomicIsize = AtomicIsize::new(0);

const MENU_OPEN: usize = 1;
const MENU_PAUSE: usize = 2;
const MENU_EXIT: usize = 3;
const MENU_CAPTURE: usize = 4;
const MENU_SETTINGS: usize = 5;
const MENU_SHOT_DIR: usize = 6;
const MENU_DELAY_3: usize = 7;
const MENU_DELAY_5: usize = 8;
const MENU_PIN_CLIP: usize = 9;
const MENU_RESTORE_PIN: usize = 10;

static TX: OnceLock<Sender<history::HistoryCmd>> = OnceLock::new();
static CONFIG: OnceLock<Mutex<Config>> = OnceLock::new();
static PAUSED: AtomicBool = AtomicBool::new(false);
/// 主窗口句柄，给 IPC 线程 post 消息用。
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
type PendingNotify = (String, String, Option<String>);
/// 待显示的托盘气泡（标题、正文、点击后要打开的路径）。
static PENDING_NOTIFY: OnceLock<Mutex<Option<PendingNotify>>> = OnceLock::new();
/// 上一次气泡要打开的路径，`NIN_BALLOONUSERCLICK` 时用。
static LAST_NOTIFY_PATH: OnceLock<Mutex<Option<String>>> = OnceLock::new();
/// 配置唯一写入者的状态（当前值 + 修订号）。
static CONFIG_SERVICE: OnceLock<Mutex<config_service::ConfigService>> = OnceLock::new();
/// Explorer 重启时会广播 `TaskbarCreated`，收到后需重新添加托盘图标。
static WM_TASKBARCREATED: AtomicU32 = AtomicU32::new(0);
/// 首次启动标记：用于在托盘就绪后弹一次快捷键提示。
static FIRST_RUN: AtomicBool = AtomicBool::new(false);
/// 启动时配置不可信的原因（用于托盘提示）。
static CONFIG_ERROR: OnceLock<String> = OnceLock::new();
/// 剪贴板图片异步处理队列（消息线程只做快速 DIB 快照）。
static IMAGE_QUEUE: OnceLock<std::sync::Arc<image_worker::SharedQueue>> = OnceLock::new();

struct PendingConfig {
    next: Config,
    base_rev: u64,
    reply: Sender<Result<Response, String>>,
}

/// 等待消息线程真正应用完成的配置请求。
static PENDING_CONFIG: OnceLock<Mutex<Option<PendingConfig>>> = OnceLock::new();

fn zero<T>() -> T {
    unsafe { std::mem::zeroed() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn main() -> Result<()> {
    clippin_core::logging::install_panic_hook("daemon");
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

    // 配置读取：区分首次启动 / 有效 / 不可读或解析失败；绝不覆盖坏文件。
    let (config, config_bad) = match clippin_core::config::load_strict() {
        clippin_core::config::ConfigLoad::Loaded(cfg) => (cfg, None),
        clippin_core::config::ConfigLoad::FirstRun => {
            FIRST_RUN.store(true, Ordering::Relaxed);
            let cfg = Config::default();
            if let Err(err) = cfg.save() {
                log_line(&format!("首次初始化配置失败: {err:#}"));
            }
            (cfg, None)
        }
        clippin_core::config::ConfigLoad::Invalid(reason) => (Config::default(), Some(reason)),
    };
    if let Some(reason) = &config_bad {
        PAUSED.store(true, Ordering::Relaxed);
        let _ = CONFIG_ERROR.set(reason.clone());
        log_line(&format!("配置文件不可信，已暂停记录并保留原文件: {reason}"));
    }
    let _ = CONFIG.set(Mutex::new(config.clone()));
    i18n::set_lang_str(&config.language);
    let _ = CONFIG_SERVICE.set(Mutex::new(config_service::ConfigService::new(
        config.clone(),
        0,
    )));

    // 启动项跟配置对齐：用户在别处关掉过、或换了 exe 位置，都顺手修正。
    // 配置不可信时不拿默认值去改真实开机项。
    if config_bad.is_none() {
        match autostart::sync(config.start_with_windows) {
            Ok(()) => log_line(if config.start_with_windows {
                "已写入开机自启"
            } else {
                "已清除开机自启"
            }),
            Err(err) => log_line(&format!("开机自启同步失败: {err}")),
        }
    }

    let store = Store::open(&paths::db_path())?;
    let (tx, rx) = mpsc::channel::<history::HistoryCmd>();
    let _ = TX.set(tx);
    spawn_writer(store, rx);
    // 图片解码/指纹/缩放/编码放到独立 worker；消息线程只入队，不阻塞热键。
    let queue = image_worker::SharedQueue::with_default_budget();
    let _ = IMAGE_QUEUE.set(queue.clone());
    let _ = image_worker::spawn_worker(queue, process_clipboard_image);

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

/// 等待历史写线程的真实结果（带超时，IPC 线程不持锁等待）。
fn history_wait<T, F>(build: F) -> Result<T>
where
    F: FnOnce(Sender<Result<T>>) -> history::HistoryCmd,
{
    let tx = TX.get().context("历史写线程未就绪")?;
    history::call_with_timeout(tx, build, std::time::Duration::from_secs(15))
}

fn history_send(cmd: history::HistoryCmd) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(cmd);
    }
}

// ------------------------------------------------------------------ IPC

fn handle_request(request: Request) -> Response {
    match request {
        Request::GetConfig => match config_snapshot() {
            Ok((rev, toml)) => Response::ConfigSnapshot { rev, toml },
            Err(err) => {
                log_line(&format!("读取配置快照失败: {err:#}"));
                Response::Err(format!("{err:#}"))
            }
        },
        Request::ApplyConfigPatch { base_rev, patch } => request_config_apply(base_rev, patch),
        other => match handle_inner(other) {
            Ok(()) => Response::Ok,
            Err(err) => {
                log_line(&format!("IPC 处理失败: {err:#}"));
                Response::Err(format!("{err:#}"))
            }
        },
    }
}

fn config_snapshot() -> Result<(u64, String)> {
    let holder = CONFIG_SERVICE.get().context("配置服务未就绪")?;
    let svc = holder
        .lock()
        .map_err(|_| anyhow::anyhow!("配置服务锁异常"))?;
    svc.snapshot()
}

/// IPC 线程：校验补丁、把真正的应用动作交给消息线程，并等待真实回执（带超时，不持锁等待）。
fn request_config_apply(base_rev: u64, patch: String) -> Response {
    static APPLY_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let _serial = match APPLY_LOCK.get_or_init(|| Mutex::new(())).lock() {
        Ok(guard) => guard,
        Err(_) => return Response::Err("配置应用锁异常".to_owned()),
    };
    let Some(holder) = CONFIG_SERVICE.get() else {
        return Response::Err("配置服务未就绪".to_owned());
    };
    // 1) 检查版本 + 合并校验（只短暂持锁，不做副作用）
    let next = {
        let Ok(svc) = holder.lock() else {
            return Response::Err("配置服务锁异常".to_owned());
        };
        match svc.check_patch(base_rev, &patch) {
            Ok(next) => next,
            Err(config_service::ApplyError::Conflict {
                current_rev,
                current_toml,
            }) => {
                return Response::ConfigSnapshot {
                    rev: current_rev,
                    toml: current_toml,
                }
            }
            Err(err) => return Response::Err(err.message()),
        }
    };
    // 2) 交给消息线程：注册热键 / 同步开机项 / 原子写盘，成功才算生效
    let (reply_tx, reply_rx) = mpsc::channel();
    let slot = PENDING_CONFIG.get_or_init(|| Mutex::new(None));
    match slot.lock() {
        Ok(mut pending) => {
            if pending.is_some() {
                return Response::Err("另一项配置变更尚未完成，请稍后重试".to_owned());
            }
            *pending = Some(PendingConfig {
                next,
                base_rev,
                reply: reply_tx,
            });
        }
        Err(_) => return Response::Err("配置队列锁异常".to_owned()),
    }
    post(WM_IPC_APPLY_CONFIG);
    match reply_rx.recv_timeout(std::time::Duration::from_secs(8)) {
        Ok(Ok(response)) => response,
        Ok(Err(reason)) => Response::Err(reason),
        Err(_) => Response::Err("应用配置超时，已保持旧设置".to_owned()),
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
        } => incoming::reject_legacy(&png_path, width, height),
        Request::HandoffImage {
            name,
            width,
            height,
        } => accept_handoff(name, width, height),
        Request::TogglePin(id) => {
            history_wait(|reply| history::HistoryCmd::TogglePin { id, reply }).map(|_| ())
        }
        Request::Delete(id) => {
            history_wait(|reply| history::HistoryCmd::Delete { id, reply }).map(|_| ())
        }
        Request::ClearUnpinned => history_wait(|reply| history::HistoryCmd::ClearBefore {
            ts: 0,
            include_pinned: false,
            reply,
        })
        .map(|_| ()),
        Request::DeleteMany { ids } => {
            history_wait(|reply| history::HistoryCmd::DeleteMany { ids, reply }).map(|_| ())
        }
        Request::ClearBefore { ts } => history_wait(|reply| history::HistoryCmd::ClearBefore {
            ts,
            include_pinned: false,
            reply,
        })
        .map(|_| ()),
        Request::ClearIncludingPinned { ts } => {
            history_wait(|reply| history::HistoryCmd::ClearBefore {
                ts,
                include_pinned: true,
                reply,
            })
            .map(|_| ())
        }
        Request::Echo { hash, head } => {
            echo_register(&hash, &head);
            Ok(())
        }
        Request::EchoRegister { hash, text } => {
            echo_register(&hash, &text);
            Ok(())
        }
        Request::EchoRevoke { hash, text } => {
            echo_revoke(&hash, &text);
            Ok(())
        }
        Request::StartDelayedCapture { delay_secs } => {
            start_delayed_capture(delay_secs);
            Ok(())
        }
        Request::PinClipboard => {
            spawn_pin_clipboard();
            Ok(())
        }
        Request::RestoreLastPin => {
            restore_last_pin();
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
            queue_notify(title, text, open_path);
            Ok(())
        }
        Request::Shutdown => {
            post(WM_IPC_QUIT);
            Ok(())
        }
        Request::GetConfig | Request::ApplyConfigPatch { .. } => {
            bail!("配置请求应由 handle_request 处理")
        }
    }
}

fn post(message: u32) {
    let hwnd = MAIN_HWND.load(Ordering::Relaxed) as HWND;
    if !hwnd.is_null() {
        unsafe { PostMessageW(hwnd, message, 0, 0) };
    }
}

/// v2 交接：只接受 incoming 目录内自有命名的普通文件；成功入库后才删除文件。
/// 通过历史写线程的真实回执判断业务是否成功，失败时文件保留并返回 Err。
fn accept_handoff(name: String, width: u32, height: u32) -> Result<()> {
    if PAUSED.load(Ordering::Relaxed) {
        bail!("已暂停记录，图片未入历史");
    }
    let dir = paths::incoming_dir();
    let cfg = current_config();
    incoming::accept_own(&dir, &name, width, height, |png, w, h| {
        if !cfg.store_images {
            return Ok(());
        }
        let tx = TX.get().context("历史写线程未就绪")?;
        let (reply_tx, reply_rx) = mpsc::channel();
        tx.send(history::HistoryCmd::Image {
            png: png.to_vec(),
            width: w,
            height: h,
            max_px: cfg.image_max_px,
            reply: Some(reply_tx),
        })
        .map_err(|_| anyhow::anyhow!("历史写线程已退出"))?;
        match reply_rx.recv_timeout(std::time::Duration::from_secs(15)) {
            Ok(result) => result,
            Err(_) => bail!("等待图片入库超时"),
        }
    })
}

/// 排队一条托盘提示（供当前请求与后台图片队列拒绝提示共用）。
fn queue_notify(title: String, text: String, open_path: Option<String>) {
    if let Ok(mut slot) = PENDING_NOTIFY.get_or_init(|| Mutex::new(None)).lock() {
        *slot = Some((title, text, open_path));
    }
    post(WM_IPC_NOTIFY);
}

/// image worker：解码 DIB 快照 → 一次处理（指纹/缩放/编码）→ 预计算指纹入库。
/// 处理前再次确认暂停/类型开关，取消状态变化后才轮到执行的任务。
fn process_clipboard_image(job: image_worker::QueuedImage) {
    if PAUSED.load(Ordering::Relaxed) {
        log_line("图片任务已取消：记录已暂停");
        return;
    }
    let config = current_config();
    if !config.store_images {
        log_line("图片任务已取消：图片记录已关闭");
        return;
    }
    let Some((rgba, width, height)) = clipboard::decode_dib_rgba(&job.dib) else {
        log_line(&format!(
            "剪贴板图片解码失败，未入历史（序列号 {}）",
            job.sequence
        ));
        return;
    };
    let processed =
        match clippin_core::image_util::prepare_from_rgba(rgba, width, height, config.image_max_px) {
            Ok(processed) => processed,
            Err(err) => {
                log_line(&format!("剪贴板图片处理失败，未入历史: {err:?}"));
                return;
            }
        };
    // 回声校验：面板粘贴/截图复制写入的同一张图不再重复入库（同一操作只走一条存储路径）。
    if eat_echo(&processed.raw_fingerprint, "") {
        return;
    }
    history_send(history::HistoryCmd::ImageReady {
        png: processed.png,
        width: processed.width,
        height: processed.height,
        fingerprint: processed.stored_fingerprint,
        source_app: job.source_app,
    });
}

fn spawn_panel(extra: &[&str]) {
    let panel = paths::sibling_exe("clippin-panel");
    if !panel.exists() {
        log_line("找不到 clippin-panel.exe");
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

static ACTIVE_OVERLAY: OnceLock<Mutex<Option<std::process::Child>>> = OnceLock::new();

fn spawn_overlay() {
    let overlay = paths::sibling_exe("clippin-overlay");
    if !overlay.exists() {
        log_line("找不到 clippin-overlay.exe");
        return;
    }
    let allow_multi = current_config().allow_multi_capture;
    if !allow_multi {
        let slot = ACTIVE_OVERLAY.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = slot.lock() {
            if let Some(child) = guard.as_mut() {
                match child.try_wait() {
                    Ok(None) => {
                        // 已有截图窗口正在运行，单实例模式下跳过重复叠加
                        log_line("已有截图窗口运行中，已阻止重复重叠截图（可在设置中开启连续多开）");
                        return;
                    }
                    _ => {
                        *guard = None;
                    }
                }
            }
            if let Ok(child) = std::process::Command::new(&overlay).spawn() {
                *guard = Some(child);
            }
            return;
        }
    }
    let _ = std::process::Command::new(overlay).spawn();
}

/// 延时截图：在独立线程等待后启动覆盖层，不阻塞消息循环和热键响应。
fn start_delayed_capture(delay_secs: u8) {
    let secs = delay_secs.clamp(1, 30);
    queue_notify(
        "ClipPin 延时截图".to_owned(),
        format!("{secs} 秒后自动冻结屏幕并开始截图…"),
        None,
    );
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(secs as u64));
        spawn_overlay();
    });
}

/// 把当前剪贴板内容（图片 / HEX 色值 / 文本）直接贴到桌面。
fn spawn_pin_clipboard() {
    let pin = paths::sibling_exe("clippin-pin");
    if !pin.exists() {
        log_line("找不到 clippin-pin.exe");
        return;
    }
    let _ = std::process::Command::new(pin).arg("--clipboard").spawn();
}

/// 恢复最近一次关闭的贴图窗口。
fn restore_last_pin() {
    let state = paths::last_pin_path();
    let Ok(raw) = std::fs::read_to_string(&state) else {
        queue_notify(
            "ClipPin 贴图".to_owned(),
            "暂无可恢复的历史贴图".to_owned(),
            None,
        );
        return;
    };
    let path = raw.trim();
    if path.is_empty() || !std::path::Path::new(path).exists() {
        queue_notify(
            "ClipPin 贴图".to_owned(),
            "上次关闭的贴图文件已不存在".to_owned(),
            None,
        );
        return;
    }
    let pin = paths::sibling_exe("clippin-pin");
    if !pin.exists() {
        log_line("找不到 clippin-pin.exe");
        return;
    }
    let _ = std::process::Command::new(pin).arg(path).spawn();
}

/// 上次异常退出可能留下没消费完的临时图：只清理自有命名且超过保护期的文件，
/// 不做整目录删除，非自有文件永远保留。
fn cleanup_incoming() {
    let removed = incoming::cleanup_stale(
        &paths::incoming_dir(),
        std::time::SystemTime::now(),
        incoming::MIN_AGE,
    );
    if removed > 0 {
        log_line(&format!("清理了 {removed} 个过期的截图交接文件"));
    }
}

// ------------------------------------------------------------------ 写库线程

fn spawn_writer(store: Store, rx: mpsc::Receiver<history::HistoryCmd>) {
    let _ = history::spawn(store, rx, paths::blobs_dir(), |store| {
        let cfg = current_config();
        let _ = store.prune(cfg.max_items, cfg.max_days);
        let now = clippin_core::db::now_ts();
        if now - LAST_SWEEP.load(Ordering::Relaxed) as i64 > 600 {
            sweep_orphans(store);
        }
    });
}

/// 清掉库里不再引用的旧原图和缩略图。引用查询异常时整批保留。
fn sweep_orphans(store: &Store) {
    let now = clippin_core::db::now_ts();
    LAST_SWEEP.store(now as isize, Ordering::Relaxed);
    match cleanup::sweep(
        &paths::blobs_dir(),
        &paths::data_dir().join("thumbs"),
        std::time::SystemTime::now(),
        || store.blob_paths(),
    ) {
        Ok(0) => {}
        Ok(removed) => log_line(&format!("清理了 {removed} 个无引用的图片文件")),
        Err(err) => log_line(&format!("图片引用读取异常，已跳过清理：{err:#}")),
    }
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

    let taskbar_msg_name = wide("TaskbarCreated");
    WM_TASKBARCREATED.store(
        RegisterWindowMessageW(taskbar_msg_name.as_ptr()),
        Ordering::Relaxed,
    );

    AddClipboardFormatListener(hwnd);
    register_hotkeys(hwnd, config);
    add_tray(hwnd);
    if CONFIG_ERROR.get().is_some() {
        balloon(
            hwnd,
            tr("ClipPin 配置不可信", "ClipPin Config Warning"),
            tr(
                "已暂停记录，原配置文件未改动",
                "Recording paused. Original config file preserved.",
            ),
        );
    } else if FIRST_RUN.load(Ordering::Relaxed) {
        let body = if is_en() {
            format!(
                "{} Clipboard · {} Capture · {} Search",
                config.hotkey, config.capture_hotkey, config.search_hotkey
            )
        } else {
            format!(
                "{} 剪贴板 · {} 截图 · {} 搜索",
                config.hotkey, config.capture_hotkey, config.search_hotkey
            )
        };
        balloon(hwnd, tr("ClipPin 已就绪", "ClipPin is Ready"), &body);
    }
    log_line("daemon 就绪");

    let mut msg: MSG = zero();
    while GetMessageW(&mut msg, zero(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    Ok(())
}

unsafe fn register_hotkeys(hwnd: HWND, config: &Config) {
    let (mods, vk) = hotkey::parse(&config.hotkey)
        .unwrap_or((hotkey::MOD_CONTROL | hotkey::MOD_SHIFT, 'V' as u32));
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
    let config = Config::load();
    i18n::set_lang_str(&config.language);
    if let Some(holder) = CONFIG.get() {
        if let Ok(mut current) = holder.lock() {
            *current = config.clone();
        }
    }
    update_tray_tip(hwnd);
    if let Some(holder) = CONFIG_SERVICE.get() {
        if let Ok(mut svc) = holder.lock() {
            let _ = svc.replace_current(config.clone());
        }
    }
    register_hotkeys(hwnd, &config);
    // 启动项也跟配置对齐一次，防止用户手动改了注册表后状态错位。
    if let Err(err) = autostart::sync(config.start_with_windows) {
        log_line(&format!("重载开机自启失败: {err}"));
    }
    log_line("配置已重载");
}

/// 事务式重新注册三个全局热键：先全部注销，再逐个注册；任一失败由调用方恢复旧配置。
unsafe fn register_all_hotkeys(hwnd: HWND, config: &Config) -> Result<()> {
    UnregisterHotKey(hwnd, HOTKEY_PANEL);
    UnregisterHotKey(hwnd, HOTKEY_CAPTURE);
    UnregisterHotKey(hwnd, HOTKEY_SEARCH);
    for (id, name, spec) in [
        (HOTKEY_PANEL, "面板热键", config.hotkey.as_str()),
        (HOTKEY_CAPTURE, "截图热键", config.capture_hotkey.as_str()),
        (HOTKEY_SEARCH, "搜索热键", config.search_hotkey.as_str()),
    ] {
        let (mods, vk) =
            hotkey::parse(spec).ok_or_else(|| anyhow::anyhow!("{name}格式不正确: {spec}"))?;
        if RegisterHotKey(hwnd, id, mods | hotkey::MOD_NOREPEAT, vk) == 0 {
            bail!("{name} {spec} 已被其他程序占用");
        }
    }
    Ok(())
}

/// 在消息线程里真正应用一份新配置：热键 → 开机项 → 原子落盘；任一步失败回滚到旧配置。
unsafe fn apply_config_on_thread(hwnd: HWND, old: &Config, next: &Config) -> Result<()> {
    if let Err(err) = register_all_hotkeys(hwnd, next) {
        let _ = register_all_hotkeys(hwnd, old);
        return Err(err);
    }
    if let Err(err) = autostart::sync(next.start_with_windows) {
        let _ = register_all_hotkeys(hwnd, old);
        return Err(err.context("同步开机自启失败"));
    }
    if let Err(err) = next.save() {
        let _ = autostart::sync(old.start_with_windows);
        let _ = register_all_hotkeys(hwnd, old);
        return Err(err.context("写入配置文件失败"));
    }
    Ok(())
}

/// 消息线程处理待应用的配置：成功后更新唯一写者状态/缓存，并把真实结果回执给 IPC 线程。
unsafe fn handle_pending_config_apply(hwnd: HWND) {
    let Some(slot) = PENDING_CONFIG.get() else {
        return;
    };
    let pending = match slot.lock() {
        Ok(mut guard) => guard.take(),
        Err(_) => None,
    };
    let Some(pending) = pending else {
        return;
    };
    let old = current_config();
    let result = apply_config_on_thread(hwnd, &old, &pending.next);
    if let Err(err) = result {
        let _ = pending.reply.send(Err(format!("{err:#}")));
        return;
    }
    let applied = match CONFIG_SERVICE.get() {
        Some(holder) => match holder.lock() {
            Ok(mut svc) => svc.finish_apply(pending.next.clone(), pending.base_rev),
            Err(_) => Err(config_service::ApplyError::ApplyFailed(
                "配置服务锁异常".to_owned(),
            )),
        },
        None => Err(config_service::ApplyError::ApplyFailed(
            "配置服务未就绪".to_owned(),
        )),
    };
    let response = match applied {
        Ok(rev) => {
            i18n::set_lang_str(&pending.next.language);
            if let Some(holder) = CONFIG.get() {
                if let Ok(mut current) = holder.lock() {
                    *current = pending.next.clone();
                }
            }
            update_tray_tip(hwnd);
            Ok(Response::ConfigApplied { rev })
        }
        Err(config_service::ApplyError::Conflict {
            current_rev,
            current_toml,
        }) => Ok(Response::ConfigSnapshot {
            rev: current_rev,
            toml: current_toml,
        }),
        Err(err) => Err(err.message()),
    };
    let _ = pending.reply.send(response);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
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
            match wparam & 0xFFFF {
                MENU_OPEN => spawn_panel(&[]),
                MENU_CAPTURE => spawn_overlay(),
                MENU_DELAY_3 => start_delayed_capture(3),
                MENU_DELAY_5 => start_delayed_capture(5),
                MENU_PIN_CLIP => spawn_pin_clipboard(),
                MENU_RESTORE_PIN => restore_last_pin(),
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
                    update_tray_tip(hwnd);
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
        WM_IPC_APPLY_CONFIG => {
            handle_pending_config_apply(hwnd);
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
            UnregisterHotKey(hwnd, HOTKEY_SEARCH);
            remove_tray(hwnd);
            PostQuitMessage(0);
            0
        }
        other => {
            let created = WM_TASKBARCREATED.load(Ordering::Relaxed);
            if created != 0 && other == created {
                add_tray(hwnd);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

unsafe fn on_clipboard_update() {
    use clippin_core::privacy::{ClipKind, Decision, PrivacyRules};

    let config = current_config();
    let mut rules = PrivacyRules::from_config(&config);
    rules.paused = PAUSED.load(Ordering::Relaxed);
    // 在读取任何内容之前先判断系统排除标记（ExcludeClipboardContentFromMonitorProcessing /
    // CanIncludeInClipboardHistory=0）和隐私规则；被排除的内容不解码、不落盘。
    let system_excluded = clipboard::is_history_excluded();
    let source_app = shell::clipboard_source_app();

    if clipboard::has_files() {
        if let Decision::Skip(reason) =
            rules.evaluate(ClipKind::Files, source_app.as_deref(), system_excluded)
        {
            log_line(&format!(
                "跳过{}内容入库: {reason}",
                ClipKind::Files.label()
            ));
            return;
        }
        if let Some(files) = clipboard::read_files() {
            let joined = files.join("\n");
            let hash = clippin_core::hash::content_hash("files", joined.as_bytes());
            if eat_echo(&hash, &joined) {
                return;
            }
            history_send(history::HistoryCmd::Files { files, source_app });
            return;
        }
    }
    if clipboard::has_image() {
        if let Decision::Skip(reason) =
            rules.evaluate(ClipKind::Image, source_app.as_deref(), system_excluded)
        {
            log_line(&format!(
                "跳过{}内容入库: {reason}",
                ClipKind::Image.label()
            ));
            return;
        }
        // 消息线程只做快速 DIB 字节快照（已释放剪贴板），解码/指纹/缩放/编码交给 image worker。
        if let Some(snap) = clipboard::snapshot_image() {
            let Some(queue) = IMAGE_QUEUE.get() else {
                log_line("图片队列未就绪，已拒绝入队");
                return;
            };
            match queue.submit_with_source(snap.sequence, snap.dib, source_app) {
                image_worker::EnqueueResult::Enqueued => {}
                image_worker::EnqueueResult::TooLarge { bytes, limit } => {
                    let reason = format!(
                        "单张图片 {} MiB 超过队列预算 {} MiB，未入历史",
                        bytes / (1024 * 1024),
                        limit / (1024 * 1024)
                    );
                    log_line(&reason);
                    queue_notify("图片未入历史".to_owned(), reason, None);
                }
                image_worker::EnqueueResult::Full {
                    queued,
                    queued_bytes,
                } => {
                    let reason = format!(
                        "图片处理队列已满（排队 {queued} 张 / {} MiB），本次图片未入历史",
                        queued_bytes / (1024 * 1024)
                    );
                    log_line(&reason);
                    queue_notify("图片未入历史".to_owned(), reason, None);
                }
            }
            return;
        }
    }
    if let Decision::Skip(reason) =
        rules.evaluate(ClipKind::Text, source_app.as_deref(), system_excluded)
    {
        log_line(&format!("跳过{}内容入库: {reason}", ClipKind::Text.label()));
        return;
    }
    // 网页 / Word / 飞书复制都会同时带 HTML 或 RTF，
    // 直接读 CF_UNICODETEXT 常拿到被压平或截断的一段，优先用富文本抽出来的纯文本。
    let text = clipboard::read_rich_text().or_else(clipboard::read_text);
    if let Some(text) = text {
        if !text.is_empty() {
            let hash = clippin_core::hash::content_hash("text", text.as_bytes());
            if eat_echo(&hash, &text) {
                return;
            }
            if let Some(kind) = sensitive::classify(&text) {
                if config.skip_sensitive {
                    log_line(&format!("跳过疑似{kind}内容，未入库"));
                    return;
                }
            }
            history_send(history::HistoryCmd::Text {
                text,
                max_bytes: config.max_text_kb * 1024,
                source_app,
            });
        }
    }
}

fn echo_store() -> &'static Mutex<EchoStore> {
    ECHO.get_or_init(|| Mutex::new(EchoStore::default()))
}

fn echo_register(hash: &str, text: &str) {
    if let Ok(mut store) = echo_store().lock() {
        store.register(hash, text, clippin_core::db::now_ts());
    }
}

fn echo_revoke(hash: &str, text: &str) {
    if let Ok(mut store) = echo_store().lock() {
        store.revoke(hash, text);
    }
}

/// 这条剪贴板内容是不是「我们自己刚写进去的」：精确匹配，一次写入只吞一次。
fn eat_echo(hash: &str, text: &str) -> bool {
    match echo_store().lock() {
        Ok(mut store) => store.consume(hash, text, clippin_core::db::now_ts()),
        Err(_) => false,
    }
}

/// exe 里嵌的资源图标（见 build.rs），拿不到就退回系统默认。
unsafe fn app_icon() -> HICON {
    let instance = GetModuleHandleW(std::ptr::null());
    let icon = LoadIconW(instance, std::ptr::without_provenance::<u16>(1));
    if icon.is_null() {
        LoadIconW(std::ptr::null_mut(), IDI_APPLICATION)
    } else {
        icon
    }
}

unsafe fn tray_tip_text() -> &'static str {
    if PAUSED.load(Ordering::Relaxed) {
        tr("ClipPin · 已暂停记录", "ClipPin · Recording Paused")
    } else {
        tr("ClipPin · 剪贴板 + 截图", "ClipPin · Clipboard & Screenshot")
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
    copy_utf16(&mut nid.szTip, tray_tip_text());
    Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn update_tray_tip(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = zero();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_TIP;
    copy_utf16(&mut nid.szTip, tray_tip_text());
    Shell_NotifyIconW(NIM_MODIFY, &nid);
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
        if let Ok(mut last) = LAST_NOTIFY_PATH.get_or_init(|| Mutex::new(None)).lock() {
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
    append_menu(menu, MENU_OPEN, tr("打开历史面板", "Open Clipboard"));
    append_menu(menu, MENU_CAPTURE, tr("截图", "Screenshot"));
    append_menu(menu, MENU_DELAY_3, tr("延时截图（3 秒）", "Delayed Capture (3s)"));
    append_menu(menu, MENU_DELAY_5, tr("延时截图（5 秒）", "Delayed Capture (5s)"));
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    append_menu(menu, MENU_PIN_CLIP, tr("贴图（当前剪贴板）", "Pin Clipboard"));
    append_menu(menu, MENU_RESTORE_PIN, tr("恢复上次贴图", "Restore Last Pin"));
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    append_menu(menu, MENU_SETTINGS, tr("设置...", "Settings..."));
    append_menu(menu, MENU_SHOT_DIR, tr("打开截图目录", "Open Screenshots Folder"));
    let pause_text = if PAUSED.load(Ordering::Relaxed) {
        tr("继续记录", "Resume Recording")
    } else {
        tr("暂停记录", "Pause Recording")
    };
    append_menu(menu, MENU_PAUSE, pause_text);
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    append_menu(menu, MENU_EXIT, tr("退出", "Quit"));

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
    clippin_core::logging::log_line("daemon", message);
}

#[cfg(test)]
mod echo_tests {
    use super::*;

    #[test]
    fn echo_register_then_consume_once_matches_normalized_text() {
        let mut store = EchoStore::default();
        store.register("hash-1", "hello\r\nworld  \r\n", 100);
        // 系统把 CRLF 改写后仍能精确命中（全文规范化后相等）
        assert!(store.consume("hash-1", "hello\nworld", 100));
        assert!(
            !store.consume("hash-1", "hello\nworld", 100),
            "一次写入只吞一次"
        );
    }

    #[test]
    fn echo_register_failure_revoke_removes_entry() {
        let mut store = EchoStore::default();
        store.register("hash-2", "copied text", 100);
        assert!(store.revoke("hash-2", "copied text"), "撤销应命中预登记项");
        assert!(
            !store.consume("hash-2", "copied text", 100),
            "撤销后不能吞掉后续事件"
        );
        // 撤销不存在/不匹配的项不应误删其他条目
        store.register("hash-3", "keep me", 100);
        assert!(!store.revoke("hash-2", "copied text"));
        assert!(store.consume("hash-3", "keep me", 100));
    }

    #[test]
    fn echo_exact_match_does_not_swallow_shared_prefix_real_copy() {
        let mut store = EchoStore::default();
        let shared = "A".repeat(96);
        let mine = format!("{shared} my copied content");
        let real = format!("{shared} totally different real copy");
        store.register("hash-mine", &mine, 100);
        assert!(
            !store.consume("hash-real", &real, 100),
            "只共享前 96 个字符的真实复制不能被当成回声吞掉"
        );
        assert!(
            !store.consume("hash-real", &shared, 100),
            "较短前缀也不能吞"
        );
        assert!(
            store.consume("hash-mine", &mine, 100),
            "真正的自身写入仍要被吞掉"
        );
    }

    #[test]
    fn echo_expires_after_ttl() {
        let mut store = EchoStore::default();
        store.register("hash-4", "expiring text", 100);
        assert!(!store.consume("hash-4", "expiring text", 100 + EchoStore::TTL_SECS + 1));
        store.register("hash-5", "fresh text", 200);
        assert!(store.consume("hash-5", "fresh text", 200 + EchoStore::TTL_SECS - 1));
    }
}
