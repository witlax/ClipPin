use std::path::PathBuf;

/// 是否处于便携模式：exe 同级目录存在 `portable.txt` 标记文件时启用，
/// 所有配置、数据库、原图与日志都放在 exe 同级 `data\` 目录，不写 `%APPDATA%`。
pub fn is_portable() -> bool {
    exe_dir().join("portable.txt").exists()
}

/// 数据目录：便携模式下用 `<exe>/data`，否则用 `%APPDATA%\ClipPin`（取不到时退回 `<exe>/data`）。
pub fn data_dir() -> PathBuf {
    if is_portable() {
        return exe_dir().join("data");
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        return PathBuf::from(appdata).join("ClipPin");
    }
    exe_dir().join("data")
}

pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn db_path() -> PathBuf {
    data_dir().join("clippin.db")
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.toml")
}

/// 图片等二进制内容的存放目录（不塞进 SQLite）。
pub fn blobs_dir() -> PathBuf {
    data_dir().join("blobs")
}

pub fn blob_path(name: &str) -> PathBuf {
    blobs_dir().join(name)
}

pub fn log_path() -> PathBuf {
    data_dir().join("clippin.log")
}

/// `%USERPROFILE%\Pictures\ClipPin`，截图默认往这儿放。
pub fn pictures_dir() -> PathBuf {
    if let Ok(home) = std::env::var("USERPROFILE") {
        return PathBuf::from(home).join("Pictures").join("ClipPin");
    }
    exe_dir().join("shots")
}

/// 覆盖层交给 daemon 入库的临时 PNG 目录（IPC 只传路径，不传大块数据）。
pub fn incoming_dir() -> PathBuf {
    data_dir().join("incoming")
}

/// 剪贴板直贴 / 贴图缓存目录。
pub fn pins_dir() -> PathBuf {
    data_dir().join("pins")
}

/// 最近一次关闭的贴图路径（用于「恢复上次贴图」）。
pub fn last_pin_path() -> PathBuf {
    data_dir().join("last_pin.txt")
}

/// 同级目录里的兄弟进程（clippin-daemon / clippin-panel / ...）。
pub fn sibling_exe(name: &str) -> PathBuf {
    exe_dir().join(format!("{name}.exe"))
}

pub fn ensure_dirs() -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir())?;
    std::fs::create_dir_all(blobs_dir())
}


