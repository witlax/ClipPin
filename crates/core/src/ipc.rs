//! 进程间通信：命名管道 + postcard。
//!
//! 只做「短命令」，不传大块数据（图片走文件路径）。
//! daemon 起一个服务线程串行处理请求，其余进程用 [`call`] 发一次等一次。

use std::io::{Read, Write};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

pub const PIPE_NAME: &str = r"\\.\pipe\clippin-daemon";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Request {
    Ping,
    /// 打开历史面板。
    OpenPanel,
    /// 打开设置页。
    OpenSettings,
    /// 启动截图覆盖层。
    StartCapture,
    /// 截图/贴图把结果交给 daemon 入库。
    SaveImage {
        png_path: String,
        width: u32,
        height: u32,
    },
    /// 面板里的条目操作。
    TogglePin(i64),
    Delete(i64),
    ClearUnpinned,
    /// 多选删除。
    DeleteMany {
        ids: Vec<i64>,
    },
    /// 清除时间点之前的记录（不动置顶）；`ts` = 0 表示除置顶外全清。
    ClearBefore {
        ts: i64,
    },
    /// 面板刚把内容写进剪贴板：下一次剪贴板事件若命中就跳过（不刷新时间、不置顶）。
    Echo {
        hash: String,
        /// 文本内容开头一小段，给「系统改写换行/空白」留个兜底。
        head: String,
    },
    /// 配置改过了，重新注册热键/重载设置。
    ReloadConfig,
    /// 弹一条托盘气泡提示；`open_path` 非空时点气泡会打开它。
    Notify {
        title: String,
        text: String,
        open_path: Option<String>,
    },
    /// 退出常驻进程。
    Shutdown,
    /// v2 截图交接：覆盖层已独占写入 incoming 目录，只传文件名与尺寸。
    /// daemon 只接受 incoming 目录内自有命名；旧版 `SaveImage` 不再接受。
    HandoffImage {
        name: String,
        width: u32,
        height: u32,
    },
    /// 分时清除，连置顶一起清（用户在清除对话框里明确取消「保留置顶」）。
    ClearIncludingPinned {
        ts: i64,
    },
    /// 读取当前生效配置快照（rev + TOML）。
    GetConfig,
    /// 字段级配置补丁：base_rev 与 daemon 当前修订不一致时返回 ConfigSnapshot 供合并重试。
    ApplyConfigPatch {
        base_rev: u64,
        patch: String,
    },
    /// 先登记自身写入的回声（在真正写剪贴板之前调用），防止被当成新复制内容顶回最前。
    EchoRegister {
        hash: String,
        text: String,
    },
    /// 写剪贴板失败时撤销预先登记的回声。
    EchoRevoke {
        hash: String,
        text: String,
    },
    /// 延时截图（秒）：daemon 异步倒计时后拉起覆盖层。
    StartDelayedCapture {
        delay_secs: u8,
    },
    /// 直接把当前剪贴板（图片 / 色值 / 文本）贴到屏幕。
    PinClipboard,
    /// 恢复最近一次关闭的贴图窗口。
    RestoreLastPin,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Response {
    Ok,
    Err(String),
    /// 设置已由 daemon 真正应用，返回新的配置修订号。
    ConfigApplied {
        rev: u64,
    },
    /// 配置快照：GetConfig 的返回值；或配置补丁遇到版本冲突时返回当前快照。
    ConfigSnapshot {
        rev: u64,
        toml: String,
    },
}

fn write_frame(file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
    file.write_all(&(bytes.len() as u32).to_le_bytes())?;
    file.write_all(bytes)?;
    file.flush()
}

fn read_frame(file: &mut std::fs::File, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    file.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "消息过大",
        ));
    }
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

/// 客户端：连一次、发一个请求、读一个响应。
pub fn call(request: &Request) -> Result<Response> {
    let mut file = connect()?;
    let payload = postcard::to_allocvec(request).context("序列化请求失败")?;
    write_frame(&mut file, &payload).context("发送请求失败")?;
    let reply = read_frame(&mut file, 1024 * 1024).context("读取响应失败")?;
    let response: Response = postcard::from_bytes(&reply).context("解析响应失败")?;
    Ok(response)
}

/// 服务端：串行 accept，交给 `handler` 处理。
/// 返回后在后台线程里一直跑，直到进程退出或收到 Shutdown。
pub fn serve<F>(handler: F)
where
    F: Fn(Request) -> Response + Send + 'static,
{
    std::thread::Builder::new()
        .name("clippin-ipc".into())
        .spawn(move || loop {
            match accept() {
                Ok(mut file) => {
                    let request = read_frame(&mut file, 1024 * 1024)
                        .ok()
                        .and_then(|bytes| postcard::from_bytes::<Request>(&bytes).ok());
                    let Some(request) = request else { continue };
                    let shutdown = matches!(request, Request::Shutdown);
                    let response = handler(request);
                    let reply = postcard::to_allocvec(&response).unwrap_or_default();
                    let _ = write_frame(&mut file, &reply);
                    drop(file);
                    if shutdown {
                        break;
                    }
                }
                Err(_) => {
                    // 没有客户端时立即返回，睡一下避免空转。
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        })
        .ok();
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::os::windows::io::{FromRawHandle, RawHandle};
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const PIPE_UNLIMITED_INSTANCES: u32 = 255;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn connect() -> Result<std::fs::File> {
        let name = wide(PIPE_NAME);
        let handle = unsafe {
            windows_sys::Win32::Storage::FileSystem::CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            bail!("连不上 daemon（管道不存在）");
        }
        Ok(unsafe { std::fs::File::from_raw_handle(handle as RawHandle) })
    }

    pub fn accept() -> Result<std::fs::File> {
        let name = wide(PIPE_NAME);
        let handle: HANDLE = unsafe {
            windows_sys::Win32::System::Pipes::CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                8192,
                8192,
                0,
                std::ptr::null(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            bail!("CreateNamedPipeW 失败");
        }
        let file = unsafe { std::fs::File::from_raw_handle(handle as RawHandle) };
        let ok = unsafe {
            windows_sys::Win32::System::Pipes::ConnectNamedPipe(handle, std::ptr::null_mut())
        };
        if ok == 0 {
            // 已有客户端连上时返回 false，错误码 ERROR_PIPE_CONNECTED(535) 属正常。
            let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            if err != 535 {
                return Err(std::io::Error::from_raw_os_error(err as i32).into());
            }
        }
        Ok(file)
    }
}

#[cfg(windows)]
pub use win::{accept, connect};

#[cfg(not(windows))]
pub fn connect() -> Result<std::fs::File> {
    bail!("命名管道只在 Windows 上实现")
}
