use std::hash::{Hash, Hasher};

/// 内容指纹。用于去重：同一种类型 + 同一份内容只保留一条。
pub fn content_hash(kind: &str, bytes: &[u8]) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    kind.hash(&mut h);
    bytes.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// 图片按「尺寸 + 像素」取指纹。
///
/// 不能直接对 PNG 字节取指纹：同一张图经两次编码（我们合成的 PNG vs 系统回读
/// 剪贴板再编码的 PNG）字节完全不同，会导致截图在历史里出现两条。
pub fn image_hash(width: u32, height: u32, rgba: &[u8]) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    "image".hash(&mut h);
    width.hash(&mut h);
    height.hash(&mut h);
    rgba.hash(&mut h);
    format!("{:016x}", h.finish())
}

