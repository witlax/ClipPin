//! 截图临时文件交接（覆盖层侧）。
//!
//! 交接规则：
//! 1. 文件名 = `clippin-in-{pid}-{seq}.png`，pid + 进程内单调序号保证唯一；
//! 2. 先独占创建 `.part`（create_new，绝不覆盖已有文件），写完关闭后 rename 成正式名；
//! 3. 通过 IPC v2 `HandoffImage` 只传文件名；daemon 成功入库才返回 Ok；
//! 4. 任何失败（服务断开 / 业务拒绝）都返回 Err 给调用方展示“已复制，未入历史”，
//!    并清理自己刚写的临时文件，不留下泄漏。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Context, Result};
use clippin_core::ipc::Response;

pub const PREFIX: &str = "clippin-in-";
pub const SUFFIX: &str = ".png";
const PART_SUFFIX: &str = ".part";

static NEXT: AtomicU64 = AtomicU64::new(1);

/// 进程内单调序号：并发/同一毫秒的交接也不会撞名。
pub fn next_seq() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub fn unique_name(pid: u32, seq: u64) -> String {
    format!("{PREFIX}{pid}-{seq}{SUFFIX}")
}

/// 与 daemon 侧 `incoming::is_own_name` 保持同一规则。
pub fn is_own_name(name: &str) -> bool {
    let Some(rest) = name
        .strip_prefix(PREFIX)
        .and_then(|s| s.strip_suffix(SUFFIX))
    else {
        return false;
    };
    let Some((pid, seq)) = rest.split_once('-') else {
        return false;
    };
    let digits_ok =
        |s: &str| !s.is_empty() && s.len() <= 9 && s.bytes().all(|b| b.is_ascii_digit());
    digits_ok(pid) && digits_ok(seq)
}

/// 独占写入临时文件并原子发布成正式文件名。
/// 目标名已存在时返回 Err，原文件保持不变。
pub fn create_exclusive_png(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
    if !is_own_name(name) {
        bail!("交接文件名不符合自有规则: {name}");
    }
    std::fs::create_dir_all(dir).context("创建 incoming 目录失败")?;
    let part = dir.join(format!("{name}{PART_SUFFIX}"));
    let final_path = dir.join(name);
    if final_path.exists() {
        bail!("交接目标已存在: {name}");
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part)
        .with_context(|| format!("独占创建交接文件失败: {name}"))?;
    if let Err(err) = file.write_all(bytes).and_then(|_| file.flush()) {
        drop(file);
        let _ = std::fs::remove_file(&part);
        return Err(err).context("写交接文件失败");
    }
    drop(file);
    // Windows 上 rename 到已存在的目标会失败，不会覆盖别人的文件。
    if let Err(err) = std::fs::rename(&part, &final_path) {
        let _ = std::fs::remove_file(&part);
        return Err(err).with_context(|| format!("发布交接文件失败: {name}"));
    }
    Ok(final_path)
}

/// 完整交接：写文件 -> IPC 提交 -> 检查业务回执。
/// `call(name, width, height)` 必须返回 daemon 的 `Response`。
pub fn deliver<F>(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    width: u32,
    height: u32,
    call: F,
) -> Result<()>
where
    F: FnOnce(&str, u32, u32) -> Result<Response>,
{
    let path = create_exclusive_png(dir, name, bytes)?;
    let outcome = match call(name, width, height) {
        Ok(Response::Ok) => Ok(()),
        Ok(Response::Err(reason)) => Err(anyhow::anyhow!("图片未入历史：{reason}")),
        Ok(_) => Err(anyhow::anyhow!("图片未入历史：daemon 返回未预期响应")),
        Err(err) => Err(anyhow::anyhow!("图片未入历史：{err}")),
    };
    if outcome.is_err() {
        // 自己写的交接文件可以安全回收，避免失败后残留。
        let _ = std::fs::remove_file(&path);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "clippin-exp-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn export_concurrent_same_time_unique_names() {
        let dir = temp_dir("concurrent");
        let mut handles = Vec::new();
        for _ in 0..8 {
            let d = dir.clone();
            handles.push(std::thread::spawn(move || {
                let name = unique_name(std::process::id(), next_seq());
                create_exclusive_png(&d, &name, b"png-bytes").unwrap();
                name
            }));
        }
        let mut names: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 8, "8 个并发交接必须得到 8 个不同文件名");
        for n in &names {
            assert_eq!(std::fs::read(dir.join(n)).unwrap(), b"png-bytes");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_existing_name_not_overwritten() {
        let dir = temp_dir("exists");
        let name = unique_name(4242, 7);
        std::fs::write(dir.join(&name), b"original").unwrap();
        let err = create_exclusive_png(&dir, &name, b"attacker").unwrap_err();
        assert!(err.to_string().contains("已存在"), "{err:#}");
        assert_eq!(std::fs::read(dir.join(&name)).unwrap(), b"original");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_service_down_reports_error_and_cleans_own_file() {
        let dir = temp_dir("down");
        let name = unique_name(4243, 1);
        let err = deliver(&dir, &name, b"data", 10, 20, |_n, _w, _h| {
            Err(anyhow::anyhow!("连不上 daemon（管道不存在）"))
        })
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("未入历史"), "{msg}");
        assert!(!dir.join(&name).exists(), "失败后自己的交接文件应被清理");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_business_reject_surfaces_error() {
        let dir = temp_dir("reject");
        let name = unique_name(4244, 2);
        let err = deliver(&dir, &name, b"data", 10, 20, |_n, _w, _h| {
            Ok(Response::Err("写库失败".to_owned()))
        })
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("未入历史"), "{msg}");
        assert!(msg.contains("写库失败"), "{msg}");
        assert!(!dir.join(&name).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_echo_hash_matches_clipboard_fingerprint() {
        let bgra: Vec<u8> = (0..12u32)
            .flat_map(|i| [(i * 7) as u8, (i * 13) as u8, (i * 29) as u8, 255u8])
            .collect();
        let frame = clippin_capture::screen::Frame {
            x: 0,
            y: 0,
            width: 4,
            height: 3,
            bgra,
        };
        let echo_hash =
            clippin_core::image_util::fingerprint_bgra(&frame.bgra, frame.width, frame.height);
        let png = clippin_capture::screen::to_png_bytes(&frame).unwrap();
        let clip_hash = clippin_core::image_util::png_fingerprint(&png).unwrap();
        assert_eq!(
            echo_hash, clip_hash,
            "覆盖层回声指纹必须与 daemon 从剪贴板回读（PNG 解码）的像素指纹一致，才能精确吞掉回声"
        );
    }

    #[test]
    fn export_ok_keeps_final_file_for_daemon() {
        let dir = temp_dir("ok");
        let name = unique_name(4245, 3);
        deliver(&dir, &name, b"data", 10, 20, |n, w, h| {
            assert_eq!(n, name);
            assert_eq!((w, h), (10, 20));
            Ok(Response::Ok)
        })
        .unwrap();
        assert_eq!(std::fs::read(dir.join(&name)).unwrap(), b"data");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
