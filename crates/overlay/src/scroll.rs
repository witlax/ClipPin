//! 滚动长截图核心算法：抗 ClearType / 稀疏白底文档 / 滚动条干扰 / 粘性顶底栏的
//! 活跃行加权 SAD 模板匹配拼接，以及长截图完成后的交互式剪裁坐标映射。

/// 像素行比较时屏蔽右侧滚动条的宽度（像素）。
fn match_width(width: usize) -> usize {
    if width > 96 {
        width - 22
    } else {
        width
    }
}

/// 计算单行在 `[0..mw)` 内的水平边缘能量（区分真实文字/图像行与纯色留白行）。
fn row_energy(buf: &[u8], y: usize, mw: usize, stride: usize) -> u32 {
    let base = y * stride;
    if base + mw * 4 > buf.len() || mw < 6 {
        return 0;
    }
    let step = if mw > 160 { 2 } else { 1 };
    let mut sum = 0u32;
    let mut prev_luma = luma(buf, base);
    let mut x = step;
    while x < mw {
        let cur = luma(buf, base + x * 4);
        sum += cur.abs_diff(prev_luma) as u32;
        prev_luma = cur;
        x += step;
    }
    sum
}

#[inline]
fn luma(buf: &[u8], off: usize) -> u8 {
    // BGRA
    let b = buf[off] as u32;
    let g = buf[off + 1] as u32;
    let r = buf[off + 2] as u32;
    ((r * 77 + g * 150 + b * 29) >> 8) as u8
}

/// 统计两帧在内容区（排除右侧滚动条）中变化超过阈值的像素比例（0.0..=1.0）。
/// 即使页面 95% 是纯白底色、只有几行短文字滚动，也能稳定检出变化，同时过滤闪烁光标。
pub fn frame_diff_ratio(
    a: &[u8],
    b: &[u8],
    width: usize,
    height: usize,
    stride: usize,
) -> f32 {
    let mw = match_width(width);
    if mw == 0 || height == 0 {
        return 0.0;
    }
    let step_x = if mw > 200 { 4 } else { 1 };
    let step_y = if height > 200 { 2 } else { 1 };
    let mut changed = 0u32;
    let mut total = 0u32;
    let mut y = 0;
    while y < height {
        let base = y * stride;
        if base + mw * 4 > a.len() || base + mw * 4 > b.len() {
            break;
        }
        let mut x = 0;
        while x < mw {
            let o = base + x * 4;
            let d = a[o].abs_diff(b[o]) as u32
                + a[o + 1].abs_diff(b[o + 1]) as u32
                + a[o + 2].abs_diff(b[o + 2]) as u32;
            if d > 20 {
                changed += 1;
            }
            total += 1;
            x += step_x;
        }
        y += step_y;
    }
    if total == 0 {
        0.0
    } else {
        changed as f32 / total as f32
    }
}

/// 判断两行是否几乎相同（同时校验平均差 <= 2.5 且显著差异像素比例 <= 1%，
/// 防止宽白底页面上一两个短词被平均差稀释成“相同行”）。
fn rows_similar(a: &[u8], b: &[u8], y: usize, mw: usize, stride: usize) -> bool {
    let base = y * stride;
    if base + mw * 4 > a.len() || base + mw * 4 > b.len() || mw == 0 {
        return false;
    }
    let step = if mw > 640 { 2 } else { 1 };
    let mut sum = 0u32;
    let mut diff_px = 0u32;
    let mut px_cnt = 0u32;
    let mut x = 0;
    while x < mw {
        let o = base + x * 4;
        let d = a[o].abs_diff(b[o]) as u32
            + a[o + 1].abs_diff(b[o + 1]) as u32
            + a[o + 2].abs_diff(b[o + 2]) as u32;
        sum += d;
        if d > 24 {
            diff_px += 1;
        }
        px_cnt += 1;
        x += step;
    }
    if px_cnt == 0 {
        return false;
    }
    let mad = sum as f32 / (px_cnt * 3) as f32;
    let max_bad = (px_cnt / 120).max(2);
    mad <= 2.5 && diff_px <= max_bad
}

/// 判断区间 `[y0..y1)` 是否真的包含视觉细节（非纯白留白带），防止误把空白页边距当成粘性顶/底栏。
fn band_has_detail(buf: &[u8], y0: usize, y1: usize, mw: usize, stride: usize) -> bool {
    let thresh = (mw / 12).max(8) as u32;
    for y in y0..y1 {
        if row_energy(buf, y, mw, stride) >= thresh {
            return true;
        }
    }
    false
}

/// 两帧顶部固定不动的粘性顶栏行数（例如浏览器地址栏/应用标题栏）。
/// 若顶部相同区域只是纯色留白（无视觉细节），返回 0，避免把文档上边距误判为固定顶栏。
pub fn leading_equal_rows(a: &[u8], b: &[u8], width: usize, height: usize, stride: usize) -> usize {
    let mw = match_width(width);
    let cap = height / 2;
    let mut n = 0;
    while n < cap && rows_similar(a, b, n, mw, stride) {
        n += 1;
    }
    if n == 0 || !band_has_detail(a, 0, n, mw, stride) {
        return 0;
    }
    n
}

/// 两帧底部固定不动的粘性底栏行数（例如状态栏/输入栏）。
/// 若底部相同区域全是纯色留白（无任何边缘细节），返回 0，避免误裁文档末尾留白。
pub fn trailing_equal_rows(a: &[u8], b: &[u8], width: usize, height: usize, stride: usize) -> usize {
    let mw = match_width(width);
    let cap = height / 2;
    let mut n = 0;
    while n < cap {
        let y = height - 1 - n;
        if !rows_similar(a, b, y, mw, stride) {
            break;
        }
        n += 1;
    }
    if n == 0 {
        return 0;
    }
    let top_y = height - n;
    if band_has_detail(a, top_y, height, mw, stride) {
        n
    } else {
        0
    }
}

/// 计算单行 `a[ya]` 与 `b[yb]` 之间的平均绝对 RGB 差（0..255）。
fn row_pair_mad(a: &[u8], b: &[u8], ya: usize, yb: usize, mw: usize, stride: usize) -> f32 {
    let ba = ya * stride;
    let bb = yb * stride;
    if ba + mw * 4 > a.len() || bb + mw * 4 > b.len() || mw == 0 {
        return 255.0;
    }
    let step = if mw > 640 { 4 } else if mw > 240 { 2 } else { 1 };
    let mut sum = 0u32;
    let mut cnt = 0u32;
    let mut x = 0;
    while x < mw {
        let oa = ba + x * 4;
        let ob = bb + x * 4;
        sum += a[oa].abs_diff(b[ob]) as u32
            + a[oa + 1].abs_diff(b[ob + 1]) as u32
            + a[oa + 2].abs_diff(b[ob + 2]) as u32;
        cnt += 3;
        x += step;
    }
    sum as f32 / cnt.max(1) as f32
}

/// 计算多行条带 `prev[ay..ay+sh]` 与 `next[ny..ny+sh]` 的平均绝对 RGB 差。
#[allow(clippy::too_many_arguments)]
fn strip_mad(
    prev: &[u8],
    next: &[u8],
    ay: usize,
    ny: usize,
    sh: usize,
    mw: usize,
    stride: usize,
    step_y: usize,
) -> f32 {
    let mut sum = 0.0f32;
    let mut rows = 0u32;
    let mut dy = 0;
    while dy < sh {
        sum += row_pair_mad(prev, next, ay + dy, ny + dy, mw, stride);
        rows += 1;
        dy += step_y;
    }
    sum / rows.max(1) as f32
}

/// 基于「高纹理锚点条带 + 活跃行精验」求纵向向下滚动的像素位移 `s`（`prev[y+s] ≈ next[y]`）。
///
/// 在稀疏白底网页/聊天窗口上专门按非留白活跃行打分，杜绝被大面积纯白底色稀释误判。
/// 返回 `0` 表示未滚动或无法高置信对齐。
pub fn find_vertical_shift(
    prev: &[u8],
    next: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    header: usize,
    footer: usize,
) -> usize {
    let mw = match_width(width);
    let top = header;
    let bot = height.saturating_sub(footer);
    if bot <= top + 28 || mw < 4 {
        return 0;
    }
    let vh = bot - top;

    // 像素级变化检测：真正几乎没动才提前返回（不会像全图平均 MAD 那样误杀稀疏文字页）
    if frame_diff_ratio(prev, next, width, height, stride) < 0.0012 {
        return 0;
    }

    // 计算每行水平纹理能量，挑选文字/图像最密集的锚点条带（避开纯白留白带）
    let energies: Vec<u32> = (0..height)
        .map(|y| row_energy(prev, y, mw, stride))
        .collect();
    let max_e = energies[top..bot].iter().copied().max().unwrap_or(0);
    let active_thresh = (max_e / 8).max((mw / 16) as u32).max(4);

    let strip_h = (vh / 5).clamp(20, 44).min(vh - 10);
    let mut best_ay = bot - strip_h;
    let mut best_score = -1.0f64;
    let ay_min = top + 4;
    let ay_max = bot - strip_h;
    for ay in ay_min..=ay_max {
        let e_sum: u32 = energies[ay..ay + strip_h].iter().copied().sum();
        // 靠下区域轻微加权，确保一次滚 60%~75% 屏高时锚点仍留在 next 上半区内
        let pos_weight = 0.65 + 0.35 * ((ay - ay_min) as f64 / (ay_max - ay_min).max(1) as f64);
        let score = e_sum as f64 * pos_weight;
        if score > best_score {
            best_score = score;
            best_ay = ay;
        }
    }

    // 在 next[top..best_ay] 上滑动搜索候选位移 s = best_ay - ny
    let max_shift = (best_ay - top).min(vh - 16);
    if max_shift < 4 {
        return 0;
    }
    let step_y = if strip_h >= 24 { 2 } else { 1 };
    let mut top_candidates: Vec<(usize, f32)> = Vec::with_capacity(12);
    for s in 4..=max_shift {
        let ny = best_ay - s;
        let mad = strip_mad(prev, next, best_ay, ny, strip_h, mw, stride, step_y);
        if top_candidates.len() < 12 {
            top_candidates.push((s, mad));
            top_candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
        } else if mad < top_candidates[11].1 {
            top_candidates[11] = (s, mad);
            top_candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
        }
    }

    // 在整个重叠区域上同时评估「活跃行误差 + 全重叠行误差」，取最精确位移
    let mut best_s = 0usize;
    let mut best_score_err = f32::MAX;
    let mut best_active = f32::MAX;
    let mut best_full = f32::MAX;
    for (s, _) in top_candidates {
        for cand in s.saturating_sub(1).max(4)..=(s + 1).min(max_shift) {
            let full = full_overlap_mad(prev, next, top, bot, cand, mw, stride);
            let active = active_overlap_mad(
                prev,
                next,
                &energies,
                active_thresh,
                top,
                bot,
                cand,
                mw,
                stride,
            );
            let combined = active * 0.7 + full * 0.3;
            if combined < best_score_err {
                best_score_err = combined;
                best_active = active;
                best_full = full;
                best_s = cand;
            }
        }
    }

    if best_s < 4 {
        return 0;
    }
    // 和「未滚动 (shift=0)」的活跃行误差比对：真实滚动的对齐误差会断崖式下降
    let zero_active = active_overlap_mad(
        prev,
        next,
        &energies,
        active_thresh,
        top,
        bot,
        0,
        mw,
        stride,
    );
    if best_full <= 9.5 && best_active <= 14.0 && best_active < zero_active * 0.65 {
        best_s
    } else {
        0
    }
}

#[allow(clippy::too_many_arguments)]
fn active_overlap_mad(
    prev: &[u8],
    next: &[u8],
    energies: &[u32],
    thresh: u32,
    top: usize,
    bot: usize,
    shift: usize,
    mw: usize,
    stride: usize,
) -> f32 {
    let overlap = bot.saturating_sub(top + shift);
    if overlap < 12 {
        return 255.0;
    }
    let mut active_rows = Vec::with_capacity(48);
    for dy in 0..overlap {
        if energies[top + shift + dy] >= thresh {
            active_rows.push(dy);
        }
    }
    if active_rows.len() < 4 {
        return full_overlap_mad(prev, next, top, bot, shift, mw, stride);
    }
    let step = (active_rows.len() / 36).max(1);
    let mut sum = 0.0f32;
    let mut count = 0u32;
    let mut i = 0;
    while i < active_rows.len() {
        let dy = active_rows[i];
        sum += row_pair_mad(prev, next, top + shift + dy, top + dy, mw, stride);
        count += 1;
        i += step;
    }
    sum / count.max(1) as f32
}

fn full_overlap_mad(
    prev: &[u8],
    next: &[u8],
    top: usize,
    bot: usize,
    shift: usize,
    mw: usize,
    stride: usize,
) -> f32 {
    let overlap = bot.saturating_sub(top + shift);
    if overlap < 12 {
        return 255.0;
    }
    let samples = overlap.min(36);
    let mut sum = 0.0f32;
    for i in 0..samples {
        let dy = (i * (overlap - 1)) / (samples - 1).max(1);
        sum += row_pair_mad(prev, next, top + shift + dy, top + dy, mw, stride);
    }
    sum / samples as f32
}

/// 两帧之间「右侧固定不动」的列数（横向滚动用）。
pub fn trailing_equal_cols(a: &[u8], b: &[u8], width: usize, height: usize, stride: usize) -> usize {
    let cap = width / 2;
    let mut n = 0;
    while n < cap {
        let x = width - 1 - n;
        if !cols_similar(a, b, x, x, height, stride) {
            break;
        }
        n += 1;
    }
    n
}

fn cols_similar(a: &[u8], b: &[u8], xa: usize, xb: usize, height: usize, stride: usize) -> bool {
    col_pair_mad(a, b, xa, xb, height, stride) <= 2.5
}

fn col_pair_mad(a: &[u8], b: &[u8], xa: usize, xb: usize, height: usize, stride: usize) -> f32 {
    let step = if height > 160 { 4 } else { 1 };
    let mut sum = 0u32;
    let mut cnt = 0u32;
    let mut y = 0;
    while y < height {
        let oa = y * stride + xa * 4;
        let ob = y * stride + xb * 4;
        if oa + 4 > a.len() || ob + 4 > b.len() {
            break;
        }
        sum += a[oa].abs_diff(b[ob]) as u32
            + a[oa + 1].abs_diff(b[ob + 1]) as u32
            + a[oa + 2].abs_diff(b[ob + 2]) as u32;
        cnt += 3;
        y += step;
    }
    if cnt == 0 {
        255.0
    } else {
        sum as f32 / cnt as f32
    }
}

/// 横向向左滚动的像素位移（`prev[x+s] ≈ next[x]`）。
pub fn find_horizontal_shift(
    prev: &[u8],
    next: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    right: usize,
) -> usize {
    let content = width.saturating_sub(right);
    if content < 28 {
        return 0;
    }
    if frame_diff_ratio(prev, next, width, height, stride) < 0.0012 {
        return 0;
    }
    let zero_mad = full_overlap_mad_x(prev, next, content, 0, height, stride);
    let strip_w = (content / 5).clamp(16, 40).min(content - 8);
    let ax = content - strip_w;
    let max_shift = ax.min(content - 16);
    if max_shift < 4 {
        return 0;
    }
    let mut best_s = 0usize;
    let mut best_mad = f32::MAX;
    for s in 4..=max_shift {
        let nx = ax - s;
        let mut s_sum = 0.0f32;
        let mut cols = 0u32;
        let mut dx = 0;
        while dx < strip_w {
            s_sum += col_pair_mad(prev, next, ax + dx, nx + dx, height, stride);
            cols += 1;
            dx += 2;
        }
        let strip = s_sum / cols.max(1) as f32;
        if strip < 14.0 {
            let full = full_overlap_mad_x(prev, next, content, s, height, stride);
            if full < best_mad {
                best_mad = full;
                best_s = s;
            }
        }
    }
    if best_s >= 4 && best_mad <= 9.0 && best_mad < zero_mad * 0.72 {
        best_s
    } else {
        0
    }
}

fn full_overlap_mad_x(
    prev: &[u8],
    next: &[u8],
    content: usize,
    shift: usize,
    height: usize,
    stride: usize,
) -> f32 {
    let overlap = content.saturating_sub(shift);
    if overlap < 12 {
        return 255.0;
    }
    let samples = overlap.min(32);
    let mut sum = 0.0f32;
    for i in 0..samples {
        let dx = (i * (overlap - 1)) / (samples - 1).max(1);
        sum += col_pair_mad(prev, next, shift + dx, dx, height, stride);
    }
    sum / samples as f32
}

/// 拼接容量：支持超长网页（最长 16384px，总像素压在 5000 万以内）。
pub fn scroll_capacity(short_side: u32, long_side: u32) -> i32 {
    let mut cap = long_side.saturating_mul(20).min(16_384);
    if short_side as u64 * cap as u64 > 50_000_000 {
        cap = ((50_000_000 / short_side.max(1) as u64) as u32).max(long_side);
    }
    cap as i32
}

/// 计算长截图结束后的居中预览矩形与缩放比（留出顶部尺寸胶囊与底部工具栏空间）。
pub fn compute_scroll_view(
    img_w: u32,
    img_h: u32,
    monitor: (i32, i32, i32, i32),
) -> ((i32, i32, i32, i32), f32) {
    let (ml, mt, mr, mb) = monitor;
    let mw = (mr - ml).max(200);
    let mh = (mb - mt).max(200);
    let avail_w = (mw - 80).max(120) as f32;
    let avail_h = (mh - 168).max(120) as f32;
    let sx = avail_w / img_w.max(1) as f32;
    let sy = avail_h / img_h.max(1) as f32;
    let scale = sx.min(sy).clamp(0.05, 1.0);
    let vw = ((img_w as f32 * scale).round() as i32).clamp(24, mw - 40);
    let vh = ((img_h as f32 * scale).round() as i32).clamp(24, mh - 120);
    let x0 = ml + (mw - vw) / 2;
    let y0 = mt + 44 + ((mh - 160 - vh).max(0)) / 2;
    ((x0, y0, x0 + vw, y0 + vh), scale)
}

/// 将预览坐标系里的剪裁框 `sel` 映射回全分辨率长截图的像素坐标 `(sx0, sy0, sx1, sy1)`。
pub fn map_crop_to_full_res(
    sel: (i32, i32, i32, i32),
    view: (i32, i32, i32, i32),
    img_w: u32,
    img_h: u32,
) -> (i32, i32, i32, i32) {
    let vw = (view.2 - view.0).max(1) as f32;
    let vh = (view.3 - view.1).max(1) as f32;
    let iw = img_w.max(1) as i32;
    let ih = img_h.max(1) as i32;
    let sx0 = (((sel.0 - view.0) as f32 / vw) * iw as f32).round() as i32;
    let sy0 = (((sel.1 - view.1) as f32 / vh) * ih as f32).round() as i32;
    let sx1 = (((sel.2 - view.0) as f32 / vw) * iw as f32).round() as i32;
    let sy1 = (((sel.3 - view.1) as f32 / vh) * ih as f32).round() as i32;
    let x0 = sx0.clamp(0, iw - 1);
    let y0 = sy0.clamp(0, ih - 1);
    let x1 = sx1.clamp(x0 + 1, iw);
    let y1 = sy1.clamp(y0 + 1, ih);
    (x0, y0, x1, y1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_doc_scene(height: usize, width: usize) -> Vec<u8> {
        let mut out = vec![255u8; height * width * 4];
        for y in 0..height {
            let in_text = (y % 24) < 14;
            let para = y / 24;
            for x in 0..width {
                let o = (y * width + x) * 4;
                if in_text && x > 10 && x + 28 < width && ((x + para * 7 + y * 3) % 11) < 4 {
                    out[o] = ((para * 37 + y * 5) % 180) as u8;
                    out[o + 1] = ((x * 3 + para * 19) % 180) as u8;
                    out[o + 2] = ((y * 11 + x) % 180) as u8;
                }
                out[o + 3] = 255;
            }
        }
        out
    }

    fn slice_rows(scene: &[u8], stride: usize, from: usize, h: usize) -> Vec<u8> {
        scene[from * stride..(from + h) * stride].to_vec()
    }

    #[test]
    fn sad_stitcher_handles_blank_bands_cleartype_noise_and_sticky_bars() {
        let w = 200;
        let stride = w * 4;
        let scene = make_doc_scene(600, w);

        let header_bar = make_doc_scene(28, w);
        let mut footer_bar = make_doc_scene(24, w);
        for px in footer_bar.as_chunks_mut::<4>().0 {
            px[0] = px[0].saturating_sub(30);
        }

        let make_frame = |scroll_y: usize, add_noise: bool| {
            let mut f = Vec::with_capacity((28 + 220 + 24) * stride);
            f.extend_from_slice(&header_bar);
            f.extend_from_slice(&slice_rows(&scene, stride, scroll_y, 220));
            f.extend_from_slice(&footer_bar);
            if add_noise {
                for y in 0..(28 + 220 + 24) {
                    for x in 0..w {
                        let o = y * stride + x * 4;
                        if x >= w - 14 {
                            f[o] = 120;
                            f[o + 1] = 120;
                            f[o + 2] = 120;
                        } else if (x + y) % 5 == 0 {
                            f[o] = f[o].saturating_sub(2);
                            f[o + 2] = f[o + 2].saturating_add(2);
                        }
                    }
                }
            }
            f
        };

        let h = 28 + 220 + 24;
        let prev = make_frame(0, false);
        let next = make_frame(86, true);

        let hdr = leading_equal_rows(&prev, &next, w, h, stride);
        let ftr = trailing_equal_rows(&prev, &next, w, h, stride);
        assert!(hdr >= 28, "应识别粘性顶栏: hdr={hdr}");
        assert!(ftr >= 24, "应识别粘性底栏: ftr={ftr}");

        let shift = find_vertical_shift(&prev, &next, w, h, stride, hdr, ftr);
        assert_eq!(shift, 86);
    }

    #[test]
    fn sparse_white_markdown_page_aligns_precisely() {
        // 模拟 95% 纯白背景、仅有几条短文本行的聊天/文档窗口（旧 zero_mad<=2.2 会直接误拒）
        let w = 600;
        let h = 360;
        let stride = w * 4;
        let mut scene = vec![255u8; 900 * stride];
        for &(line_y, seed) in &[(60usize, 11usize), (150, 29), (240, 47), (330, 71), (430, 97)] {
            for dy in 0..10 {
                let y = line_y + dy;
                for x in 24..180 {
                    if ((x * 3 + seed + dy * 7) % 9) < 3 {
                        let o = y * stride + x * 4;
                        scene[o] = 35;
                        scene[o + 1] = 38;
                        scene[o + 2] = 44;
                    }
                }
            }
        }
        let prev = slice_rows(&scene, stride, 0, h);
        let next = slice_rows(&scene, stride, 72, h);
        let hdr = leading_equal_rows(&prev, &next, w, h, stride);
        let ftr = trailing_equal_rows(&prev, &next, w, h, stride);
        assert_eq!(hdr, 0, "顶部纯白留白不得误判为粘性顶栏");
        assert_eq!(ftr, 0, "底部纯白留白不得误判为粘性底栏");
        let shift = find_vertical_shift(&prev, &next, w, h, stride, hdr, ftr);
        assert_eq!(shift, 72, "极稀疏白底文档也应精准算出 72px 滚动位移");
    }

    #[test]
    fn no_scroll_returns_zero() {
        let w = 160;
        let stride = w * 4;
        let scene = make_doc_scene(300, w);
        let prev = slice_rows(&scene, stride, 0, 180);
        let next = prev.clone();
        assert_eq!(find_vertical_shift(&prev, &next, w, 180, stride, 0, 0), 0);
    }

    #[test]
    fn horizontal_shift_works_with_right_rail() {
        let full_w = 320;
        let h = 64;
        let mut scene = vec![240u8; full_w * h * 4];
        for y in 0..h {
            for x in 0..full_w {
                let o = (y * full_w + x) * 4;
                if ((x * 5 + y * 3) % 13) < 5 {
                    scene[o] = (x * 7 % 200) as u8;
                    scene[o + 1] = ((x + y) * 3 % 200) as u8;
                    scene[o + 2] = (y * 11 % 200) as u8;
                }
                scene[o + 3] = 255;
            }
        }
        let view_w = 140;
        let rail_w = 18;
        let w = view_w + rail_w;
        let make = |from_x: usize| {
            let mut out = vec![0u8; w * h * 4];
            for y in 0..h {
                let src = y * full_w * 4 + from_x * 4;
                let dst = y * w * 4;
                out[dst..dst + view_w * 4].copy_from_slice(&scene[src..src + view_w * 4]);
                for rx in 0..rail_w {
                    let o = dst + (view_w + rx) * 4;
                    out[o] = 40;
                    out[o + 1] = 60;
                    out[o + 2] = 90;
                    out[o + 3] = 255;
                }
            }
            out
        };
        let prev = make(0);
        let next = make(42);
        let r = trailing_equal_cols(&prev, &next, w, h, w * 4);
        assert_eq!(r, rail_w);
        assert_eq!(find_horizontal_shift(&prev, &next, w, h, w * 4, r), 42);
    }

    #[test]
    fn post_scroll_crop_maps_preview_to_full_resolution() {
        let (view, scale) = compute_scroll_view(800, 3200, (0, 0, 1920, 1080));
        assert!(scale < 0.35 && scale > 0.2);
        assert_eq!(view.2 - view.0, (800.0 * scale).round() as i32);
        let vh = view.3 - view.1;
        let crop_sel = (view.0, view.1 + vh / 4, view.2, view.3 - vh / 4);
        let full = map_crop_to_full_res(crop_sel, view, 800, 3200);
        assert_eq!(full.0, 0);
        assert_eq!(full.2, 800);
        assert!((full.1 - 800).abs() <= 8, "top crop={}", full.1);
        assert!((full.3 - 2400).abs() <= 8, "bottom crop={}", full.3);
    }
}
