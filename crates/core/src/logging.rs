//! 轻量日志与崩溃记录：无外部依赖，带自动轮转上限，避免日志无限膨胀。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use crate::{db, paths, timefmt};

/// 单份日志上限（2 MiB）；超出时轮转到 `.1` 备份，总磁盘占用封顶约 4 MiB。
pub const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

static LOG_LOCK: Mutex<()> = Mutex::new(());

/// 写一行带本地时间戳与进程标签的日志。失败时安静忽略，不干扰主流程。
pub fn log_line(tag: &str, message: &str) {
    let _guard = LOG_LOCK.lock().ok();
    let path = paths::log_path();
    let _ = write_rotated(&path, MAX_LOG_BYTES, tag, message);
}

/// 安装全局 panic 钩子：在 `windows_subsystem = "windows"` + `panic = "abort"` 下
/// 崩溃不再无声消失，而是先把位置与原因落盘到日志。
pub fn install_panic_hook(process: &'static str) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_owned());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_owned()
        };
        log_line(process, &format!("PANIC at {loc}: {payload}"));
        prev(info);
    }));
}

fn write_rotated(path: &Path, max_bytes: u64, tag: &str, message: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() >= max_bytes {
            let backup = backup_path(path);
            let _ = fs::remove_file(&backup);
            let _ = fs::rename(path, &backup);
        }
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    let now = timefmt::now();
    let ts = db::now_ts();
    writeln!(
        file,
        "[{} {:02}:{:02}:{:02} | {ts}] [{tag}] {message}",
        now.iso_date(),
        now.hour,
        now.minute,
        now.second
    )
}

fn backup_path(path: &Path) -> std::path::PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".1");
    std::path::PathBuf::from(os)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logging_rotates_when_exceeding_limit() {
        let dir = std::env::temp_dir().join(format!(
            "clippin-log-test-{}-{}",
            std::process::id(),
            db::now_ts()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("clippin.log");

        // 写几条超过 128 字节，触发轮转
        for i in 0..8 {
            write_rotated(&path, 128, "test", &format!("entry-{i}-{}", "x".repeat(32))).unwrap();
        }
        let backup = backup_path(&path);
        assert!(path.exists(), "主日志应存在");
        assert!(backup.exists(), "超限后应生成 .1 轮转备份");
        let main_len = fs::metadata(&path).unwrap().len();
        assert!(main_len < 512, "轮转后主日志应被重置，当前 {main_len}");

        let _ = fs::remove_dir_all(&dir);
    }
}
