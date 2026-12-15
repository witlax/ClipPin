//! 图片指纹与尺寸限制：把 PNG 解成像素再处理，保证「同一张图不同编码」能去重。

/// 解 PNG/JPEG 字节 → 像素指纹。解码失败返回 None（调用方退回按字节取指纹）。
pub fn png_fingerprint(bytes: &[u8]) -> Option<String> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(crate::hash::image_hash(w, h, img.as_raw()))
}

/// 入库前的降采样：最长边超过 `max_px` 就等比缩到 `max_px`。
///
/// 返回 None 表示不用改（图本来就不大，或解码失败）。`max_px == 0` 表示不限制。
///
/// 只对「历史库」用，不动用户主动保存的文件——保存要原图无损。
pub fn limit_png(bytes: &[u8], max_px: u32) -> Option<(Vec<u8>, u32, u32)> {
    if max_px == 0 {
        return None;
    }
    let img = image::load_from_memory(bytes).ok()?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 || w.max(h) <= max_px {
        return None;
    }
    let scale = max_px as f32 / w.max(h) as f32;
    let nw = ((w as f32 * scale).round() as u32).max(1);
    let nh = ((h as f32 * scale).round() as u32).max(1);
    // 用 Triangle（双线性）而不是 Lanczos3：截图多为 UI 文字，
    // 缩图只是为了避免 8K 原图进库，不需要极致锐度，省一半 CPU。
    let resized = img.resize_exact(nw, nh, image::imageops::FilterType::Triangle);
    let mut out = Vec::new();
    resized
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some((out, nw, nh))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, RgbaImage};

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, image::Rgba([200, 40, 40, 255]));
        let mut out = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn limit_png_downscales_to_max_side() {
        let bytes = png(800, 400);
        let (out, w, h) = limit_png(&bytes, 200).expect("应该降采样");
        assert_eq!((w, h), (200, 100), "长边压到上限，比例不变");
        let decoded = image::load_from_memory(&out).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (200, 100));
    }

    #[test]
    fn limit_png_keeps_small_and_zero_means_unlimited() {
        let bytes = png(120, 90);
        assert!(limit_png(&bytes, 200).is_none(), "小图不该动");
        assert!(limit_png(&bytes, 0).is_none(), "0 = 不限制");
    }

    #[test]
    fn limit_png_reports_broken_bytes() {
        assert!(limit_png(b"not a png", 100).is_none());
        assert!(png_fingerprint(b"not a png").is_none());
    }
}


