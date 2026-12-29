//! 表情包 / 收藏图库：一个目录 + PNG 文件，不建表、不进 SQLite。
//!
//! 为什么不做成数据库实体：表情包天然是"一堆图"，按文件名排序就够用，
//! 用目录换来的是——用户可以直接把文件丢进来、用资源管理器管理、备份就是拷文件夹。

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result};

use crate::paths;

/// 图库里的一张图。
#[derive(Debug, Clone)]
pub struct Item {
    pub path: PathBuf,
    /// 不带扩展名的文件名，用作显示名。
    pub name: String,
    pub w: u32,
    pub h: u32,
    pub bytes: u64,
    pub modified: SystemTime,
}

/// 图库目录（不存在就建）。
pub fn dir() -> PathBuf {
    let d = paths::data_dir().join("emoji");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn stamp() -> String {
    crate::timefmt::now().iso_minute().replace([':', '-', ' '], "")
}

/// 扫描图库，最近加的排前面。
pub fn list() -> Vec<Item> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir()) else {
        return out;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("png"))
            .unwrap_or(false)
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let (w, h) = image::image_dimensions(&path).unwrap_or((0, 0));
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        out.push(Item {
            path,
            name,
            w,
            h,
            bytes: meta.len(),
            modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        });
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.modified));
    out
}

/// 把一段 PNG 字节入库：按 `max_px` 自动缩小，重名自动加序号。
pub fn import_png(bytes: &[u8], max_px: u32, name_hint: Option<&str>) -> Result<PathBuf> {
    let (data, _w, _h) = match crate::image_util::limit_png(bytes, max_px.max(32)) {
        Some(v) => v,
        None => (bytes.to_vec(), 0, 0),
    };
    let base = name_hint
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("picker_{}", stamp()));
    let file = unique_path(&base);
    std::fs::write(&file, &data).with_context(|| format!("写入 {} 失败", file.display()))?;
    Ok(file)
}

/// 从磁盘导入一张（会读出来再压缩一次，顺便统一成 PNG）。
pub fn import_path(path: &Path, max_px: u32) -> Result<PathBuf> {
    let bytes = std::fs::read(path).with_context(|| format!("读 {} 失败", path.display()))?;
    let hint = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "image".to_owned());
    import_png(&bytes, max_px, Some(&hint))
}

/// 批量导入一个文件夹里的图片，返回成功个数。
pub fn import_folder(folder: &Path, max_px: u32) -> Result<usize> {
    let mut n = 0usize;
    for entry in std::fs::read_dir(folder)?.flatten() {
        let p = entry.path();
        let is_img = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| {
                matches!(
                    e.to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp"
                )
            })
            .unwrap_or(false);
        if is_img && import_path(&p, max_px).is_ok() {
            n += 1;
        }
    }
    Ok(n)
}

/// 删除一张（只动图库目录里的文件）。
pub fn remove(path: &Path) -> Result<()> {
    let root = dir();
    if path.starts_with(&root) {
        std::fs::remove_file(path).with_context(|| format!("删除 {} 失败", path.display()))?;
    }
    Ok(())
}

fn unique_path(base: &str) -> PathBuf {
    let dir = dir();
    let safe: String = base
        .chars()
        .map(|c| if c.is_control() { '_' } else { c })
        .collect();
    let first = dir.join(format!("{safe}.png"));
    if !first.exists() {
        return first;
    }
    for i in 2..9999 {
        let p = dir.join(format!("{safe} ({i}).png"));
        if !p.exists() {
            return p;
        }
    }
    dir.join(format!("{safe}-{}.png", stamp()))
}

/// 读成 RGBA（给 UI 建纹理用）。
pub fn load_rgba(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let img = image::open(path).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some((img.into_raw(), w, h))
}
