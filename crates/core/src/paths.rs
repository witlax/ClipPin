use std::path::PathBuf;

/// `%APPDATA%\myco`，取不到时退回 exe 所在目录。
pub fn data_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        return PathBuf::from(appdata).join("PickBoard");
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
    data_dir().join("myco.db")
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
    data_dir().join("myco.log")
}

/// `%USERPROFILE%\Pictures\PickBoard`，截图默认往这儿放。
pub fn pictures_dir() -> PathBuf {
    if let Ok(home) = std::env::var("USERPROFILE") {
        return PathBuf::from(home).join("Pictures").join("PickBoard");
    }
    exe_dir().join("shots")
}

/// 覆盖层交给 daemon 入库的临时 PNG 目录（IPC 只传路径，不传大块数据）。
pub fn incoming_dir() -> PathBuf {
    data_dir().join("incoming")
}

/// 同级目录里的兄弟进程（myco-daemon / myco-panel / ...）。
pub fn sibling_exe(name: &str) -> PathBuf {
    exe_dir().join(format!("{name}.exe"))
}

pub fn ensure_dirs() -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir())?;
    std::fs::create_dir_all(blobs_dir())
}


