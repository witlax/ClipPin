use std::path::PathBuf;

/// 应用根目录：发行版/便携版布局中辅助进程位于 `<root>\bin\`，此时返回 `<root>`；
/// 开发环境（如 `target\release\`）平铺布局时直接返回 `exe_dir()`。
pub fn app_root() -> PathBuf {
    let dir = exe_dir();
    if dir
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
    {
        if let Some(parent) = dir.parent() {
            if parent.join("ClipPin.exe").exists()
                || parent.join("portable.txt").exists()
                || parent.join("ocr").exists()
            {
                return parent.to_path_buf();
            }
        }
    }
    dir
}

/// 是否处于便携模式：应用根目录存在 `portable.txt` 标记文件时启用，
/// 所有配置、数据库、原图与日志都放在 `<root>\data\` 目录，不写 `%APPDATA%`。
pub fn is_portable() -> bool {
    app_root().join("portable.txt").exists()
}

/// 数据目录：便携模式下用 `<root>/data`，否则用 `%APPDATA%\ClipPin`（取不到时退回 `<root>/data`）。
pub fn data_dir() -> PathBuf {
    if is_portable() {
        return app_root().join("data");
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        return PathBuf::from(appdata).join("ClipPin");
    }
    app_root().join("data")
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

/// 查找同套件的兄弟进程：支持根目录主程序 `ClipPin.exe`、`<root>\bin\*.exe` 发行布局与平铺开发布局。
pub fn sibling_exe(name: &str) -> PathBuf {
    let root = app_root();
    let dir = exe_dir();
    if name.eq_ignore_ascii_case("ClipPin") || name.eq_ignore_ascii_case("clippin-daemon") {
        for cand in [
            root.join("ClipPin.exe"),
            dir.join("ClipPin.exe"),
            root.join("clippin-daemon.exe"),
            dir.join("clippin-daemon.exe"),
        ] {
            if cand.exists() {
                return cand;
            }
        }
        return root.join("ClipPin.exe");
    }
    let file = format!("{name}.exe");
    for cand in [dir.join(&file), root.join("bin").join(&file), root.join(&file)] {
        if cand.exists() {
            return cand;
        }
    }
    root.join("bin").join(&file)
}

pub fn ensure_dirs() -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir())?;
    std::fs::create_dir_all(blobs_dir())
}


