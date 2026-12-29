//! 截图交接文件的归属校验与受理（daemon 侧）。
//!
//! - 只接受 `incoming` 目录内符合 `clippin-in-<pid>-<seq>.png` 的普通文件；
//! - 旧版按任意路径传图的 `SaveImage` 请求一律拒绝，且不读不删任何文件；
//! - 成功入库后才删除交接文件；业务失败/未完成交接/重放保留文件并返回 Err；
//! - 启动清理只处理符合自有命名且超过保护期的文件，不对整个目录做无差别删除。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{bail, ensure, Context, Result};

pub const PREFIX: &str = "clippin-in-";
pub const SUFFIX: &str = ".png";
pub const PART_SUFFIX: &str = ".part";
pub const MIN_AGE: Duration = Duration::from_secs(120);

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

pub fn is_own_part_name(name: &str) -> bool {
    name.strip_suffix(PART_SUFFIX).is_some_and(is_own_name)
}

/// 旧版 `SaveImage` 的落点：明确失败，不读取也不删除传入路径。
pub fn reject_legacy(png_path: &str, width: u32, height: u32) -> Result<()> {
    let _ = (png_path, width, height);
    bail!("旧版截图交接协议已停用，图片未入历史；文件已保留")
}

fn is_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// 受理一次 v2 交接。`store` 收到图片字节与尺寸；只有它返回 Ok 才删除交接文件。
pub fn accept_own<F>(dir: &Path, name: &str, width: u32, height: u32, store: F) -> Result<()>
where
    F: FnOnce(&[u8], u32, u32) -> Result<()>,
{
    ensure!(
        is_own_name(name),
        "交接文件名不符合自有规则，已拒绝且保留文件"
    );
    let path = dir.join(name);
    let meta = fs::symlink_metadata(&path).context("交接文件不存在或无法访问")?;
    ensure!(
        meta.file_type().is_file() && !is_reparse(&meta),
        "交接路径不是普通文件，已拒绝且保留文件"
    );
    let bytes = fs::read(&path).context("读取交接文件失败")?;
    if bytes.is_empty() {
        bail!("交接图片为空，已保留文件");
    }
    // 业务失败时文件保留，由超时清理回收，方便排查与重试。
    store(&bytes, width, height)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).context("删除已入库的交接文件失败"),
    }
}

fn owned_stale(path: &Path, now: SystemTime, max_age: Duration) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    if !(is_own_name(name) || is_own_part_name(name)) {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || is_reparse(&meta) {
        return None;
    }
    let modified = meta.modified().ok()?;
    let age = now.duration_since(modified).ok()?;
    if age < max_age {
        return None;
    }
    Some(path.to_path_buf())
}

/// 只清理自有命名且超过保护期的文件，返回删除数量。
pub fn cleanup_stale(dir: &Path, now: SystemTime, max_age: Duration) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if owned_stale(&path, now, max_age).is_none() {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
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
        let dir =
            std::env::temp_dir().join(format!("clippin-in-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn incoming_rejects_foreign_paths() {
        let dir = temp_dir("foreign");
        for bad in [
            "",
            "x.png",
            "../x.png",
            "C:\\Windows\\System32\\x.png",
            "clippin-in-1-1.jpg",
            "clippin-in-1-1.png.part",
            "clippin-in-1-.png",
            "clippin-in-a-1.png",
            "clippin-in--1.png",
            "clippin-in-1-1.png.bak",
        ] {
            let err = accept_own(&dir, bad, 10, 10, |_b, _w, _h| Ok(())).unwrap_err();
            assert!(format!("{err:#}").contains("已拒绝"), "{bad}: {err:#}");
        }
        // 外部文件（哪怕名字看起来像自有文件）不能因为路径穿越被读到
        let external = dir.parent().unwrap().join(format!(
            "clippin-external-{}-{}.png",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(&external, b"external").unwrap();
        let err = accept_own(&dir, "../x.png", 10, 10, |_b, _w, _h| Ok(())).unwrap_err();
        assert!(format!("{err:#}").contains("已拒绝"), "{err:#}");
        assert!(external.exists(), "外部文件必须保持不动");
        let _ = fs::remove_file(&external);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn incoming_processes_own_file_once_and_deletes() {
        let dir = temp_dir("own");
        let name = "clippin-in-5150-3.png";
        fs::write(dir.join(name), b"png-data").unwrap();
        let mut seen = Vec::new();
        accept_own(&dir, name, 640, 480, |bytes, w, h| {
            seen.extend_from_slice(bytes);
            assert_eq!((w, h), (640, 480));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, b"png-data");
        assert!(!dir.join(name).exists(), "成功入库后交接文件应被删除");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn incoming_rejects_unfinished_handoff_and_keeps_part() {
        let dir = temp_dir("unfinished");
        let name = "clippin-in-6000-1.png";
        let part = format!("{name}{PART_SUFFIX}");
        fs::write(dir.join(&part), b"half-written").unwrap();
        let err = accept_own(&dir, name, 10, 10, |_b, _w, _h| Ok(())).unwrap_err();
        assert!(format!("{err:#}").contains("不存在"), "{err:#}");
        assert!(dir.join(&part).exists(), "未完成交接的 .part 文件必须保留");
        assert!(!dir.join(name).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn incoming_rejects_replay_and_legacy_request() {
        let dir = temp_dir("replay");
        let name = "clippin-in-7000-9.png";
        fs::write(dir.join(name), b"data").unwrap();
        accept_own(&dir, name, 2, 2, |_b, _w, _h| Ok(())).unwrap();
        let err = accept_own(&dir, name, 2, 2, |_b, _w, _h| Ok(())).unwrap_err();
        assert!(
            format!("{err:#}").contains("不存在"),
            "重放必须失败: {err:#}"
        );

        // 旧版 SaveImage 请求：即使路径指向一个真实存在的文件，也必须拒绝且保留文件
        let legacy = dir.join("202612151643.png");
        fs::write(&legacy, b"legacy").unwrap();
        let err = reject_legacy(&legacy.to_string_lossy(), 10, 10).unwrap_err();
        assert!(format!("{err:#}").contains("已停用"), "{err:#}");
        assert!(legacy.exists(), "旧版请求不得删除外部/遗留文件");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn incoming_cleanup_only_removes_old_own_files() {
        let dir = temp_dir("cleanup");
        let old_own = "clippin-in-8000-1.png";
        let old_part = "clippin-in-8001-1.png.part";
        let old_foreign = "202612151643.png";
        let fresh_own = "clippin-in-8002-1.png";
        for n in [old_own, old_part, old_foreign, fresh_own] {
            fs::write(dir.join(n), b"x").unwrap();
        }
        // 保护期内不删任何自有文件，非自有文件永远不删
        let removed_now = cleanup_stale(&dir, SystemTime::now(), MIN_AGE);
        assert_eq!(removed_now, 0, "保护期内不删");
        assert!(dir.join(fresh_own).exists());
        assert!(dir.join(old_own).exists());
        // 超过保护期后：三个自有文件（含刚过期的那一个）被删，非自有命名保留
        let future = SystemTime::now() + Duration::from_secs(3600);
        let removed = cleanup_stale(&dir, future, MIN_AGE);
        assert_eq!(removed, 3, "只删超期的自有正式文件与 .part");
        assert!(!dir.join(old_own).exists());
        assert!(!dir.join(old_part).exists());
        assert!(!dir.join(fresh_own).exists());
        assert!(dir.join(old_foreign).exists(), "非自有命名永远不删");
        let _ = fs::remove_dir_all(&dir);
    }
}
