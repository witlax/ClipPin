//! 图片指纹与尺寸限制：把 PNG 解成像素再处理，保证「同一张图不同编码」能去重。
//!
//! 005 起历史入库走「一次解码 → 可选降采样 → 至多一次编码」的 [`prepare_history_image`] /
//! [`prepare_from_rgba`]：原始像素指纹与存储像素指纹分别计算，存盘与入库不再重复解码。

/// 历史图片处理错误（损坏输入、空输入、超界尺寸）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageFlowError {
    Empty,
    ResizeBound { width: u32, height: u32 },
    Decode(String),
    Encode(String),
}

/// 一次处理结果：原始像素指纹、存储像素指纹、最终尺寸与编码字节。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessedImage {
    /// 最终要落盘/入库的 PNG 字节。
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// 原始输入像素的指纹（缩放前），用于回声/去重关联。
    pub raw_fingerprint: String,
    /// 存储像素的指纹（缩放后）；未缩放时与 raw_fingerprint 相同。
    pub stored_fingerprint: String,
    pub resized: bool,
}

/// 支持的最大边长（超过视为非法输入，避免内存放大攻击）。
pub const MAX_IMAGE_SIDE: u32 = 32_768;

#[cfg(test)]
thread_local! {
    static DECODE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_decode_calls() {
    DECODE_CALLS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn decode_calls() -> usize {
    DECODE_CALLS.with(|c| c.get())
}

fn decode_png_once(bytes: &[u8]) -> Result<image::RgbaImage, ImageFlowError> {
    #[cfg(test)]
    DECODE_CALLS.with(|c| c.set(c.get() + 1));
    image::load_from_memory(bytes)
        .map(|img| img.into_rgba8())
        .map_err(|err| ImageFlowError::Decode(err.to_string()))
}

/// 历史库图片处理：解码一次；超长边时等比降采样并重新计算存储指纹、至多编码一次；
/// 未超限时直接复用原始 PNG 字节（不重新编码、不重复解码）。
/// 只用于历史库；用户主动保存/原图拷贝不走这里。
pub fn prepare_history_image(
    input_png: &[u8],
    max_px: u32,
) -> Result<ProcessedImage, ImageFlowError> {
    if input_png.is_empty() {
        return Err(ImageFlowError::Empty);
    }
    let rgba = decode_png_once(input_png)?;
    prepare_from_image(rgba, Some(input_png), max_px)
}

/// 已经解码好的 RGBA 像素（如剪贴板 CF_DIB 直接解码）进入同一处理流程，不再解码。
pub fn prepare_from_rgba(
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    max_px: u32,
) -> Result<ProcessedImage, ImageFlowError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(ImageFlowError::Empty)?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err(ImageFlowError::Empty);
    }
    let img = image::RgbaImage::from_raw(width, height, rgba).ok_or(ImageFlowError::Empty)?;
    prepare_from_image(img, None, max_px)
}

fn prepare_from_image(
    img: image::RgbaImage,
    original_png: Option<&[u8]>,
    max_px: u32,
) -> Result<ProcessedImage, ImageFlowError> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err(ImageFlowError::Empty);
    }
    if w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE {
        return Err(ImageFlowError::ResizeBound {
            width: w,
            height: h,
        });
    }
    let raw_fingerprint = crate::hash::image_hash(w, h, img.as_raw());
    let max_side = w.max(h);
    if max_px > 0 && max_side > max_px {
        let scale = max_px as f32 / max_side as f32;
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((h as f32 * scale).round() as u32).max(1);
        // 与旧 limit_png 保持一致的 Triangle 双线性，避免缩放算法变化导致历史图指纹漂移。
        let resized = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
        let stored_fingerprint = crate::hash::image_hash(nw, nh, resized.as_raw());
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(resized)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(|err| ImageFlowError::Encode(err.to_string()))?;
        Ok(ProcessedImage {
            png,
            width: nw,
            height: nh,
            raw_fingerprint,
            stored_fingerprint,
            resized: true,
        })
    } else {
        // 无需缩放：复用原始编码字节（或仅编码一次已解码像素），不再二次编码。
        let png = match original_png {
            Some(original) => original.to_vec(),
            None => {
                let mut out = Vec::new();
                image::DynamicImage::ImageRgba8(img)
                    .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
                    .map_err(|err| ImageFlowError::Encode(err.to_string()))?;
                out
            }
        };
        Ok(ProcessedImage {
            png,
            width: w,
            height: h,
            stored_fingerprint: raw_fingerprint.clone(),
            raw_fingerprint,
            resized: false,
        })
    }
}

/// 按「尺寸 + 像素」计算 BGRA 位图（覆盖层 Frame 格式）的指纹；
/// 与对同一图像编码成 PNG 后 [`png_fingerprint`] 的结果一致，用于回声/去重关联。
pub fn fingerprint_bgra(bgra: &[u8], width: u32, height: u32) -> String {
    let mut rgba = Vec::with_capacity(bgra.len());
    for px in bgra.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
    }
    crate::hash::image_hash(width, height, &rgba)
}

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

#[cfg(test)]
mod flow_tests {
    use super::*;
    use std::io::Cursor;

    use image::{ImageEncoder, ImageFormat, RgbaImage};

    fn gradient(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([
                (x * 255 / w.max(1)) as u8,
                (y * 255 / h.max(1)) as u8,
                ((x * 3 + y * 7) % 256) as u8,
                (128 + (x % 127)) as u8,
            ])
        })
    }

    fn encode_png(img: &RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    fn encode_png_fast(img: &RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new_with_quality(
            &mut out,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::NoFilter,
        );
        encoder
            .write_image(
                img.as_raw(),
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        out
    }

    #[test]
    fn image_flow_same_pixels_different_compression_share_fingerprint() {
        let img = gradient(64, 48);
        let default_png = encode_png(&img);
        let fast_png = encode_png_fast(&img);
        assert_ne!(default_png, fast_png, "两种压缩参数应产生不同的 PNG 字节");

        let a = prepare_history_image(&default_png, 4096).unwrap();
        let b = prepare_history_image(&fast_png, 4096).unwrap();
        assert_eq!(
            a.raw_fingerprint, b.raw_fingerprint,
            "同像素不同压缩指纹必须一致"
        );
        assert_eq!(a.stored_fingerprint, b.stored_fingerprint);
        assert!(!a.resized && !b.resized);
        assert_eq!(a.png, default_png, "未缩放时复用原始编码字节");
        assert_eq!(b.png, fast_png);
    }

    #[test]
    fn image_flow_preserves_alpha_through_resize_and_encode() {
        let img = RgbaImage::from_pixel(200, 100, image::Rgba([10, 20, 30, 128]));
        let input = encode_png(&img);
        let out = prepare_history_image(&input, 50).unwrap();
        assert!(out.resized);
        assert_eq!((out.width, out.height), (50, 25));
        let decoded = image::load_from_memory(&out.png).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (50, 25));
        let px = decoded.get_pixel(10, 10);
        assert!(
            px.0[3] >= 120 && px.0[3] <= 136,
            "透明通道在缩放+编码后必须保留，实际 alpha={}",
            px.0[3]
        );
        assert_eq!(
            out.stored_fingerprint,
            png_fingerprint(&out.png).unwrap(),
            "存储指纹必须与落盘 PNG 的像素指纹一致"
        );
        assert_ne!(
            out.stored_fingerprint, out.raw_fingerprint,
            "缩放后存储指纹要重新计算"
        );
    }

    #[test]
    fn image_flow_corrupt_empty_and_oversized_inputs_error() {
        assert_eq!(prepare_history_image(b"", 100), Err(ImageFlowError::Empty));
        assert!(matches!(
            prepare_history_image(b"not an image at all", 100),
            Err(ImageFlowError::Decode(_))
        ));
        // 像素缓冲长度不匹配
        assert_eq!(
            prepare_from_rgba(vec![0u8; 12], 2, 2, 0),
            Err(ImageFlowError::Empty)
        );
        // 尺寸超上限
        let huge = vec![0u8; 4];
        assert_eq!(
            prepare_from_rgba(huge, 40_000, 1, 0),
            Err(ImageFlowError::Empty),
            "长度不匹配先判 Empty"
        );
        let huge_ok = vec![0u8; 40_000 * 4];
        assert_eq!(
            prepare_from_rgba(huge_ok, 40_000, 1, 0),
            Err(ImageFlowError::ResizeBound {
                width: 40_000,
                height: 1
            })
        );
    }

    #[test]
    fn image_flow_dimension_limits_and_zero_unlimited() {
        let img = gradient(800, 400);
        let input = encode_png(&img);

        // 超过上限：等比缩到长边 200
        let big = prepare_history_image(&input, 200).unwrap();
        assert!(big.resized);
        assert_eq!((big.width, big.height), (200, 100));
        assert!(!big.png.is_empty());

        // 恰好等于上限：不缩放
        let exact = prepare_history_image(&input, 800).unwrap();
        assert!(!exact.resized);
        assert_eq!((exact.width, exact.height), (800, 400));

        // max_px = 0：不限制
        let unlimited = prepare_history_image(&input, 0).unwrap();
        assert!(!unlimited.resized);
        assert_eq!((unlimited.width, unlimited.height), (800, 400));

        // 最小 1×1 图也不被破坏
        let one = encode_png(&RgbaImage::from_pixel(1, 1, image::Rgba([1, 2, 3, 255])));
        let out = prepare_history_image(&one, 1).unwrap();
        assert!(!out.resized);
        assert_eq!((out.width, out.height), (1, 1));
    }

    #[test]
    fn image_flow_original_bytes_and_resolution_unchanged_when_not_resized() {
        let img = gradient(320, 200);
        let original = encode_png(&img);
        let snapshot = original.clone();
        let out = prepare_history_image(&original, 4096).unwrap();
        assert_eq!(original, snapshot, "输入缓冲不能被原地改写");
        assert_eq!(out.png, snapshot, "未缩放时原图字节原样复用（不重编码）");
        assert_eq!((out.width, out.height), (320, 200), "原分辨率保持不变");
        assert_eq!(out.png.len(), snapshot.len());
    }

    #[test]
    fn image_flow_single_decode_per_normal_ingest() {
        let img = gradient(640, 480);
        let input = encode_png(&img);

        reset_decode_calls();
        let out = prepare_history_image(&input, 4096).unwrap();
        assert_eq!(decode_calls(), 1, "正常 PNG 入库全量解码次数必须 ≤1");
        assert_eq!(out.stored_fingerprint, out.raw_fingerprint);

        reset_decode_calls();
        let resized = prepare_history_image(&input, 100).unwrap();
        assert!(resized.resized);
        assert_eq!(decode_calls(), 1, "需要降采样时也只解码一次");

        reset_decode_calls();
        let raw = img.as_raw().clone();
        let from_rgba = prepare_from_rgba(raw, 640, 480, 100).unwrap();
        assert_eq!(decode_calls(), 0, "DIB 已解码的 RGBA 进入流程不应再次解码");
        assert_eq!(from_rgba.stored_fingerprint, resized.stored_fingerprint);
    }

    #[test]
    fn image_flow_bgra_fingerprint_matches_png_fingerprint() {
        let img = gradient(32, 24);
        let (w, h) = img.dimensions();
        let rgba = img.as_raw();
        let mut bgra = Vec::with_capacity(rgba.len());
        for px in rgba.as_chunks::<4>().0 {
            bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
        let expected = crate::hash::image_hash(w, h, rgba);
        assert_eq!(fingerprint_bgra(&bgra, w, h), expected);
        let png = encode_png(&img);
        assert_eq!(png_fingerprint(&png).unwrap(), expected);
    }
}
