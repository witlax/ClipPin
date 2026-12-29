//! 本程序自有临时图（OCR 交接用）：专属目录、独占创建、明确归属、闲置回收。
//!
//! - 文件名 `ocr-{pid}-{seq}.png`，只放在专属目录 `data\ocr-temp\`；
//! - 用 create_new 独占创建，同名已存在绝不覆盖；
//! - 只删除能确认属于本目录自有命名的文件；外部传入的图片一律只读、永不删除；
//! - 启动/退出时只回收「可确认闲置」的自有图：owner 进程已退出且超过宽限期，或闲置超时。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};

pub const PREFIX: &str = "ocr-";
pub const SUFFIX: &str = ".png";
/// 文件闲置超过该时长，即使 owner 仍存活也视为可回收的旧临时图。
pub const IDLE_AGE: Duration = Duration::from_secs(10 * 60);
/// owner 进程已退出后的宽限期（避免误删刚退出正在收尾的文件）。
pub const DEAD_OWNER_GRACE: Duration = Duration::from_secs(30);

pub fn ocr_temp_dir() -> PathBuf {
    crate::paths::data_dir().join("ocr-temp")
}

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

pub fn parse_owner_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
    let (pid, _) = rest.split_once('-')?;
    pid.parse::<u32>().ok()
}

/// 明确归属：必须直接位于专属目录内且符合自有命名（拒绝路径穿越/外部文件）。
pub fn is_owned_path(dir: &Path, path: &Path) -> bool {
    path.parent() == Some(dir)
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_own_name)
}

/// 独占创建一张自有临时图；同名已存在时失败，原文件不动。
pub fn create_owned(dir: &Path, pid: u32, seq: u64, bytes: &[u8]) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).context("创建临时图目录失败")?;
    let path = dir.join(format!("{PREFIX}{pid}-{seq}{SUFFIX}"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .with_context(|| format!("独占创建临时图失败: {}", path.display()))?;
    if let Err(err) = file.write_all(bytes).and_then(|_| file.flush()) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(err).context("写入临时图失败");
    }
    Ok(path)
}

/// 只释放明确归属本目录的自有文件；外部路径返回 false 且文件保持不动。
pub fn release_owned(dir: &Path, path: &Path) -> bool {
    if !is_owned_path(dir, path) {
        return false;
    }
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

fn is_reparse(meta: &std::fs::Metadata) -> bool {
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

/// 只回收可确认闲置的自有临时图：
/// - 闲置 ≥ IDLE_AGE；或
/// - owner 进程已退出且文件创建/修改已超过 DEAD_OWNER_GRACE。
///
/// 非自有命名、目录、重解析点、仍在使用的文件一律跳过。
pub fn cleanup_idle(dir: &Path, now: SystemTime, owner_alive: &dyn Fn(u32) -> bool) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_own_name(name) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() || is_reparse(&meta) {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let age = now.duration_since(modified).unwrap_or(Duration::ZERO);
        let idle = age >= IDLE_AGE;
        let abandoned = parse_owner_pid(name)
            .map(|pid| !owner_alive(pid))
            .unwrap_or(false)
            && age >= DEAD_OWNER_GRACE;
        if !(idle || abandoned) {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 进程是否仍存活（用于回收判断；拿不到句柄按已退出处理，另有宽限期兜底）。
pub fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        const STILL_ACTIVE: u32 = 259;
        if pid == 0 {
            return false;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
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
            "clippin-tmpimg-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn temp_image_create_is_exclusive_and_unique() {
        let dir = temp_dir("create");
        let a = create_owned(&dir, 100, 1, b"first").unwrap();
        let b = create_owned(&dir, 100, 2, b"second").unwrap();
        assert_ne!(a, b);
        assert_eq!(std::fs::read(&a).unwrap(), b"first");
        assert_eq!(std::fs::read(&b).unwrap(), b"second");
        // 同名再次独占创建必须失败，且原内容不被覆盖
        let err = create_owned(&dir, 100, 1, b"overwrite").unwrap_err();
        assert!(format!("{err:#}").contains("独占创建"), "{err:#}");
        assert_eq!(std::fs::read(&a).unwrap(), b"first");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_image_ownership_rejects_foreign_and_traversal() {
        let dir = temp_dir("own");
        let inside = dir.join("ocr-123-1.png");
        std::fs::write(&inside, b"x").unwrap();
        assert!(is_owned_path(&dir, &inside));
        assert!(!is_owned_path(&dir, &dir.join("foreign.png")));
        assert!(!is_owned_path(&dir, &dir.join("ocr-123-1.png.part")));
        assert!(!is_owned_path(&dir, &dir.join("ocr-a-1.png")));
        assert!(!is_owned_path(&dir, &dir.join("..").join("ocr-123-1.png")));
        assert!(!is_owned_path(
            &dir,
            Path::new("C:\\Windows\\ocr-123-1.png")
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_image_cleanup_only_removes_abandoned_and_idle_own_files() {
        let dir = temp_dir("cleanup");
        fs_names(&dir);
        let old_all = SystemTime::now() + Duration::from_secs(20 * 60);
        // 20 分钟后：所有自有文件都超过 IDLE_AGE（10 分钟），非自有文件永远不删
        let removed = cleanup_idle(&dir, old_all, &|_pid| true);
        assert_eq!(removed, 4, "4 个自有文件因闲置超时回收，外部文件保留");
        assert!(dir.join("foreign.png").exists());
        assert!(!dir.join("ocr-200-1.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn fs_names(dir: &Path) {
        for n in [
            "ocr-200-1.png", // owner 在跑，但 20 分钟后也算闲置
            "ocr-201-1.png",
            "ocr-202-1.png",
            "ocr-203-1.png",
            "foreign.png",
        ] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
    }

    #[test]
    fn temp_image_cleanup_dead_owner_needs_grace_period() {
        let dir = temp_dir("dead-owner");
        std::fs::write(dir.join("ocr-300-1.png"), b"x").unwrap();
        std::fs::write(dir.join("ocr-301-1.png"), b"y").unwrap();
        // 同时刻：owner 300 已退出但还在宽限期内 → 不删；owner 301 存活 → 不删
        let now = SystemTime::now();
        let removed = cleanup_idle(&dir, now, &|pid| pid == 301);
        assert_eq!(removed, 0);
        assert!(dir.join("ocr-300-1.png").exists());
        // 超过宽限期后：只回收 owner 已退出且过宽限期的 300
        let later = now + DEAD_OWNER_GRACE + Duration::from_secs(5);
        let removed = cleanup_idle(&dir, later, &|pid| pid == 301);
        assert_eq!(removed, 1);
        assert!(!dir.join("ocr-300-1.png").exists());
        assert!(dir.join("ocr-301-1.png").exists(), "仍在使用的临时图不能删");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_image_release_only_removes_owned_files() {
        let dir = temp_dir("release");
        let owned = create_owned(&dir, 500, 1, b"img").unwrap();
        assert!(release_owned(&dir, &owned));
        assert!(!owned.exists());
        // 重复释放幂等
        assert!(release_owned(&dir, &owned));

        let foreign = dir.join("img.png");
        std::fs::write(&foreign, b"keep").unwrap();
        assert!(!release_owned(&dir, &foreign));
        assert!(foreign.exists(), "非自有命名不能被 release 删除");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_image_external_paths_are_read_only() {
        let dir = temp_dir("external");
        let external = temp_dir("external-outside").join("ocr-999-1.png");
        std::fs::write(&external, b"outside").unwrap();
        // 文件名看起来像自有命名，但不在专属目录内：必须拒绝且文件保持不动
        assert!(!is_owned_path(&dir, &external));
        assert!(!release_owned(&dir, &external));
        assert!(external.exists());
        // 清理专属目录也绝不会碰到目录外的同名文件
        let future = SystemTime::now() + Duration::from_secs(3600);
        let removed = cleanup_idle(&dir, future, &|_| false);
        assert_eq!(removed, 0);
        assert!(external.exists());
        let _ = std::fs::remove_file(&external);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(external.parent().unwrap());
    }
}
