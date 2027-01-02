//! 高容错、全方向（上下左右滚动 + 任意 2D 拖动）长截图核心算法：
//! - 1D 行/列特征投影粗检（单帧覆盖最高 88% 视口位移，快速滚轮/拖滚动条也能秒对齐）
//! - 截尾活跃行/列加权 SAD 精验（自动剔除最差 20% 离群行，免疫闪烁光标/悬停高亮/局部动画）
//! - 2D 粗到精块匹配回退（支持地图、画布、表格等任意斜向拖动）
//! - 动态四向扩展画布 `ScrollCanvas`（支持向上、向下、向左、向右无缝扩展与回滚重定位，自动去重粘性顶/底/侧栏）

/// 两帧之间带符号的 2D 滚动/拖动位移（`next` 相对 `prev`）：
/// - `dx > 0`：向右滚/拖（画面内容向左移：`prev[x + dx] ≈ next[x]`）
/// - `dx < 0`：向左滚/拖（画面内容向右移：`prev[x] ≈ next[x + |dx|]`）
/// - `dy > 0`：向下滚/拖（画面内容向上移：`prev[y + dy] ≈ next[y]`）
/// - `dy < 0`：向上滚/拖（画面内容向下移：`prev[y] ≈ next[y + |dy|]`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollMatch {
    pub dx: i32,
    pub dy: i32,
    pub header: usize,
    pub footer: usize,
    pub left: usize,
    pub right: usize,
}

/// 纵向比较时屏蔽右侧滚动条的宽度（像素）。
fn match_width(width: usize) -> usize {
    if width > 120 {
        width - 18
    } else {
        width
    }
}

/// 横向比较时屏蔽底部滚动条的高度（像素）。
fn match_height(height: usize) -> usize {
    if height > 120 {
        height - 18
    } else {
        height
    }
}

#[inline]
fn luma(buf: &[u8], off: usize) -> u8 {
    let b = buf[off] as u32;
    let g = buf[off + 1] as u32;
    let r = buf[off + 2] as u32;
    ((r * 77 + g * 150 + b * 29) >> 8) as u8
}

/// 计算单行在 `[x0..x1)` 内的水平边缘能量（区分真实文字/图像行与纯色留白行）。
fn row_energy_range(buf: &[u8], y: usize, x0: usize, x1: usize, stride: usize) -> u32 {
    let base = y * stride;
    if x1 <= x0 + 6 || base + x1 * 4 > buf.len() {
        return 0;
    }
    let mw = x1 - x0;
    let step = if mw > 180 { 2 } else { 1 };
    let mut sum = 0u32;
    let mut prev_luma = luma(buf, base + x0 * 4);
    let mut x = x0 + step;
    while x < x1 {
        let cur = luma(buf, base + x * 4);
        sum += cur.abs_diff(prev_luma) as u32;
        prev_luma = cur;
        x += step;
    }
    sum
}

/// 计算单列在 `[y0..y1)` 内的垂直边缘能量（区分真实内容列与纯色留白列）。
fn col_energy_range(buf: &[u8], x: usize, y0: usize, y1: usize, stride: usize) -> u32 {
    if y1 <= y0 + 6 || (y1 - 1) * stride + x * 4 + 4 > buf.len() {
        return 0;
    }
    let mh = y1 - y0;
    let step = if mh > 180 { 2 } else { 1 };
    let mut sum = 0u32;
    let mut prev_luma = luma(buf, y0 * stride + x * 4);
    let mut y = y0 + step;
    while y < y1 {
        let cur = luma(buf, y * stride + x * 4);
        sum += cur.abs_diff(prev_luma) as u32;
        prev_luma = cur;
        y += step;
    }
    sum
}

/// 统计两帧在主体内容区中变化超过阈值的像素比例（0.0..=1.0）。
pub fn frame_diff_ratio(
    a: &[u8],
    b: &[u8],
    width: usize,
    height: usize,
    stride: usize,
) -> f32 {
    let mw = match_width(width);
    let mh = match_height(height);
    if mw == 0 || mh == 0 {
        return 0.0;
    }
    let step_x = if mw > 200 { 4 } else { 1 };
    let step_y = if mh > 200 { 2 } else { 1 };
    let mut changed = 0u32;
    let mut total = 0u32;
    let mut y = 0;
    while y < mh {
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

fn band_has_row_detail(buf: &[u8], y0: usize, y1: usize, mw: usize, stride: usize) -> bool {
    let thresh = (mw / 12).max(8) as u32;
    for y in y0..y1 {
        if row_energy_range(buf, y, 0, mw, stride) >= thresh {
            return true;
        }
    }
    false
}

fn cols_similar(a: &[u8], b: &[u8], x: usize, mh: usize, stride: usize) -> bool {
    if mh == 0 || (mh - 1) * stride + x * 4 + 4 > a.len() || (mh - 1) * stride + x * 4 + 4 > b.len()
    {
        return false;
    }
    let step = if mh > 640 { 2 } else { 1 };
    let mut sum = 0u32;
    let mut diff_px = 0u32;
    let mut px_cnt = 0u32;
    let mut y = 0;
    while y < mh {
        let o = y * stride + x * 4;
        let d = a[o].abs_diff(b[o]) as u32
            + a[o + 1].abs_diff(b[o + 1]) as u32
            + a[o + 2].abs_diff(b[o + 2]) as u32;
        sum += d;
        if d > 24 {
            diff_px += 1;
        }
        px_cnt += 1;
        y += step;
    }
    if px_cnt == 0 {
        return false;
    }
    let mad = sum as f32 / (px_cnt * 3) as f32;
    let max_bad = (px_cnt / 120).max(2);
    mad <= 2.5 && diff_px <= max_bad
}

fn band_has_col_detail(buf: &[u8], x0: usize, x1: usize, mh: usize, width: usize, stride: usize) -> bool {
    let thresh = (mh / 12).max(8) as u32;
    for x in x0..x1 {
        if col_energy_range(buf, x, 0, mh, stride) >= thresh {
            return true;
        }
    }
    // 纯色侧栏/滚动条轨道在列内无纵向纹理，但与相邻正文存在明显色差（区别于纯白正文页边距）
    let mean_rgb = |col: usize| -> [f32; 3] {
        let step = (mh / 32).max(1);
        let mut s = [0u32; 3];
        let mut n = 0u32;
        let mut y = 0;
        while y < mh {
            let o = y * stride + col * 4;
            if o + 4 <= buf.len() {
                s[0] += buf[o] as u32;
                s[1] += buf[o + 1] as u32;
                s[2] += buf[o + 2] as u32;
                n += 1;
            }
            y += step;
        }
        let d = n.max(1) as f32;
        [s[0] as f32 / d, s[1] as f32 / d, s[2] as f32 / d]
    };
    let sample_col = (x0 + x1) / 2;
    let adj_col = if x0 > 0 {
        x0 - 1
    } else if x1 < width {
        x1
    } else {
        return false;
    };
    let a = mean_rgb(sample_col);
    let b = mean_rgb(adj_col);
    let diff = (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs();
    diff >= 24.0
}

/// 两帧顶部固定不动的粘性顶栏行数（纯色留白返回 0）。
pub fn leading_equal_rows(a: &[u8], b: &[u8], width: usize, height: usize, stride: usize) -> usize {
    let mw = match_width(width);
    let cap = height / 3;
    let mut n = 0;
    while n < cap && rows_similar(a, b, n, mw, stride) {
        n += 1;
    }
    if n == 0 || !band_has_row_detail(a, 0, n, mw, stride) {
        return 0;
    }
    n
}

/// 两帧底部固定不动的粘性底栏行数（纯色留白返回 0）。
pub fn trailing_equal_rows(a: &[u8], b: &[u8], width: usize, height: usize, stride: usize) -> usize {
    let mw = match_width(width);
    let cap = height / 3;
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
    if band_has_row_detail(a, height - n, height, mw, stride) {
        n
    } else {
        0
    }
}

/// 两帧左侧固定不动的粘性侧栏列数（纯色留白返回 0）。
pub fn leading_equal_cols(a: &[u8], b: &[u8], width: usize, height: usize, stride: usize) -> usize {
    let mh = match_height(height);
    let cap = width / 3;
    let mut n = 0;
    while n < cap && cols_similar(a, b, n, mh, stride) {
        n += 1;
    }
    if n == 0 || !band_has_col_detail(a, 0, n, mh, width, stride) {
        return 0;
    }
    n
}

/// 两帧右侧固定不动的粘性侧栏列数（纯色留白返回 0）。
pub fn trailing_equal_cols(a: &[u8], b: &[u8], width: usize, height: usize, stride: usize) -> usize {
    let mh = match_height(height);
    let cap = width / 3;
    let mut n = 0;
    while n < cap {
        let x = width - 1 - n;
        if !cols_similar(a, b, x, mh, stride) {
            break;
        }
        n += 1;
    }
    if n == 0 {
        return 0;
    }
    if band_has_col_detail(a, width - n, width, mh, width, stride) {
        n
    } else {
        0
    }
}

#[derive(Clone, Copy)]
struct LineSig {
    b: f32,
    g: f32,
    r: f32,
    energy: u32,
}

fn build_row_sigs(buf: &[u8], x0: usize, x1: usize, height: usize, stride: usize) -> Vec<LineSig> {
    let mw = x1.saturating_sub(x0);
    let step = if mw > 480 { 4 } else if mw > 180 { 2 } else { 1 };
    let mut out = Vec::with_capacity(height);
    for y in 0..height {
        let base = y * stride;
        if mw == 0 || base + x1 * 4 > buf.len() {
            out.push(LineSig {
                b: 0.0,
                g: 0.0,
                r: 0.0,
                energy: 0,
            });
            continue;
        }
        let mut sb = 0u32;
        let mut sg = 0u32;
        let mut sr = 0u32;
        let mut energy = 0u32;
        let mut cnt = 0u32;
        let mut prev_l = luma(buf, base + x0 * 4);
        let mut x = x0;
        while x < x1 {
            let o = base + x * 4;
            let bb = buf[o] as u32;
            let gg = buf[o + 1] as u32;
            let rr = buf[o + 2] as u32;
            sb += bb;
            sg += gg;
            sr += rr;
            let l = ((rr * 77 + gg * 150 + bb * 29) >> 8) as u8;
            energy += l.abs_diff(prev_l) as u32;
            prev_l = l;
            cnt += 1;
            x += step;
        }
        let denom = cnt.max(1) as f32;
        out.push(LineSig {
            b: sb as f32 / denom,
            g: sg as f32 / denom,
            r: sr as f32 / denom,
            energy,
        });
    }
    out
}

fn build_col_sigs(buf: &[u8], y0: usize, y1: usize, width: usize, stride: usize) -> Vec<LineSig> {
    let mh = y1.saturating_sub(y0);
    let step = if mh > 480 { 4 } else if mh > 180 { 2 } else { 1 };
    let mut out = Vec::with_capacity(width);
    for x in 0..width {
        if mh == 0 || (y1 - 1) * stride + x * 4 + 4 > buf.len() {
            out.push(LineSig {
                b: 0.0,
                g: 0.0,
                r: 0.0,
                energy: 0,
            });
            continue;
        }
        let mut sb = 0u32;
        let mut sg = 0u32;
        let mut sr = 0u32;
        let mut energy = 0u32;
        let mut cnt = 0u32;
        let mut prev_l = luma(buf, y0 * stride + x * 4);
        let mut y = y0;
        while y < y1 {
            let o = y * stride + x * 4;
            let bb = buf[o] as u32;
            let gg = buf[o + 1] as u32;
            let rr = buf[o + 2] as u32;
            sb += bb;
            sg += gg;
            sr += rr;
            let l = ((rr * 77 + gg * 150 + bb * 29) >> 8) as u8;
            energy += l.abs_diff(prev_l) as u32;
            prev_l = l;
            cnt += 1;
            y += step;
        }
        let denom = cnt.max(1) as f32;
        out.push(LineSig {
            b: sb as f32 / denom,
            g: sg as f32 / denom,
            r: sr as f32 / denom,
            energy,
        });
    }
    out
}

/// 取误差列表中最好 80% 样本的截尾均值（对闪烁光标、悬停高亮、局部动画完全免疫）。
fn trimmed_mean_80(errs: &mut [f32]) -> f32 {
    if errs.is_empty() {
        return 255.0;
    }
    errs.sort_by(|a, b| a.total_cmp(b));
    let keep = (errs.len() * 4).div_ceil(5).max(1).min(errs.len());
    errs[..keep].iter().sum::<f32>() / keep as f32
}

fn row_pair_mad(a: &[u8], b: &[u8], ya: usize, yb: usize, x0: usize, x1: usize, stride: usize) -> f32 {
    let mw = x1.saturating_sub(x0);
    let ba = ya * stride;
    let bb = yb * stride;
    if mw == 0 || ba + x1 * 4 > a.len() || bb + x1 * 4 > b.len() {
        return 255.0;
    }
    let step = if mw > 640 { 4 } else if mw > 240 { 2 } else { 1 };
    let mut sum = 0u32;
    let mut cnt = 0u32;
    let mut x = x0;
    while x < x1 {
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

fn col_pair_mad(a: &[u8], b: &[u8], xa: usize, xb: usize, y0: usize, y1: usize, stride: usize) -> f32 {
    let mh = y1.saturating_sub(y0);
    if mh == 0 || (y1 - 1) * stride + xa.max(xb) * 4 + 4 > a.len().min(b.len()) {
        return 255.0;
    }
    let step = if mh > 640 { 4 } else if mh > 240 { 2 } else { 1 };
    let mut sum = 0u32;
    let mut cnt = 0u32;
    let mut y = y0;
    while y < y1 {
        let oa = y * stride + xa * 4;
        let ob = y * stride + xb * 4;
        sum += a[oa].abs_diff(b[ob]) as u32
            + a[oa + 1].abs_diff(b[ob + 1]) as u32
            + a[oa + 2].abs_diff(b[ob + 2]) as u32;
        cnt += 3;
        y += step;
    }
    sum as f32 / cnt.max(1) as f32
}

fn push_top_k(list: &mut Vec<(i32, f32)>, k: usize, item: (i32, f32)) {
    if list.len() < k {
        list.push(item);
        list.sort_by(|a, b| a.1.total_cmp(&b.1));
    } else if item.1 < list[k - 1].1 {
        list[k - 1] = item;
        list.sort_by(|a, b| a.1.total_cmp(&b.1));
    }
}

/// 1D 行特征粗检得分：对有纹理的活跃行赋予更高权重，避免大片纯白留白冲淡位移差异。
fn score_1d_shift(
    sa: &[LineSig],
    sb: &[LineSig],
    lo: usize,
    hi: usize,
    shift: i32,
    active_thresh: u32,
    energy_scale: f32,
) -> f32 {
    let abs_s = shift.unsigned_abs() as usize;
    let span = hi.saturating_sub(lo);
    if abs_s >= span {
        return f32::MAX;
    }
    let ov = span - abs_s;
    let (a0, b0) = if shift >= 0 {
        (lo + abs_s, lo)
    } else {
        (lo, lo + abs_s)
    };
    let samples = ov.min(48);
    let mut w_err = 0.0f32;
    let mut w_sum = 0.0f32;
    for i in 0..samples {
        let d = if samples <= 1 {
            0
        } else {
            (i * (ov - 1)) / (samples - 1)
        };
        let pa = sa[a0 + d];
        let pb = sb[b0 + d];
        let color_diff = (pa.b - pb.b).abs() + (pa.g - pb.g).abs() + (pa.r - pb.r).abs();
        let e_diff = (pa.energy.abs_diff(pb.energy) as f32) * energy_scale;
        let active = pa.energy >= active_thresh || pb.energy >= active_thresh;
        let w = if active { 4.0 } else { 0.4 };
        w_err += (color_diff * 0.333 + e_diff) * w;
        w_sum += w;
    }
    if w_sum <= 0.0 {
        f32::MAX
    } else {
        w_err / w_sum
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_vertical_2d(
    prev: &[u8],
    next: &[u8],
    sigs_a: &[LineSig],
    sigs_b: &[LineSig],
    active_thresh: u32,
    top: usize,
    bot: usize,
    x0: usize,
    x1: usize,
    stride: usize,
    shift: i32,
) -> (f32, f32) {
    let abs_s = shift.unsigned_abs() as usize;
    let vh = bot.saturating_sub(top);
    if abs_s >= vh {
        return (255.0, 255.0);
    }
    let ov = vh - abs_s;
    if ov < 12 {
        return (255.0, 255.0);
    }
    let (ay0, by0) = if shift >= 0 {
        (top + abs_s, top)
    } else {
        (top, top + abs_s)
    };

    // 全重叠行抽样
    let full_n = ov.min(40);
    let mut full_errs = Vec::with_capacity(full_n);
    for i in 0..full_n {
        let d = (i * (ov - 1)) / (full_n - 1).max(1);
        full_errs.push(row_pair_mad(prev, next, ay0 + d, by0 + d, x0, x1, stride));
    }
    let full_trim = trimmed_mean_80(&mut full_errs);

    // 活跃纹理行抽样
    let mut active_ds = Vec::with_capacity(48);
    for d in 0..ov {
        if sigs_a[ay0 + d].energy >= active_thresh || sigs_b[by0 + d].energy >= active_thresh {
            active_ds.push(d);
        }
    }
    let active_trim = if active_ds.len() < 4 {
        full_trim
    } else {
        let step = (active_ds.len() / 40).max(1);
        let mut active_errs = Vec::with_capacity(44);
        let mut i = 0;
        while i < active_ds.len() {
            let d = active_ds[i];
            active_errs.push(row_pair_mad(prev, next, ay0 + d, by0 + d, x0, x1, stride));
            i += step;
        }
        trimmed_mean_80(&mut active_errs)
    };

    (active_trim, full_trim)
}

#[allow(clippy::too_many_arguments)]
fn eval_horizontal_2d(
    prev: &[u8],
    next: &[u8],
    sigs_a: &[LineSig],
    sigs_b: &[LineSig],
    active_thresh: u32,
    x_left: usize,
    x_right: usize,
    y0: usize,
    y1: usize,
    stride: usize,
    shift: i32,
) -> (f32, f32) {
    let abs_s = shift.unsigned_abs() as usize;
    let vw = x_right.saturating_sub(x_left);
    if abs_s >= vw {
        return (255.0, 255.0);
    }
    let ov = vw - abs_s;
    if ov < 12 {
        return (255.0, 255.0);
    }
    let (ax0, bx0) = if shift >= 0 {
        (x_left + abs_s, x_left)
    } else {
        (x_left, x_left + abs_s)
    };

    let full_n = ov.min(40);
    let mut full_errs = Vec::with_capacity(full_n);
    for i in 0..full_n {
        let d = (i * (ov - 1)) / (full_n - 1).max(1);
        full_errs.push(col_pair_mad(prev, next, ax0 + d, bx0 + d, y0, y1, stride));
    }
    let full_trim = trimmed_mean_80(&mut full_errs);

    let mut active_ds = Vec::with_capacity(48);
    for d in 0..ov {
        if sigs_a[ax0 + d].energy >= active_thresh || sigs_b[bx0 + d].energy >= active_thresh {
            active_ds.push(d);
        }
    }
    let active_trim = if active_ds.len() < 4 {
        full_trim
    } else {
        let step = (active_ds.len() / 40).max(1);
        let mut active_errs = Vec::with_capacity(44);
        let mut i = 0;
        while i < active_ds.len() {
            let d = active_ds[i];
            active_errs.push(col_pair_mad(prev, next, ax0 + d, bx0 + d, y0, y1, stride));
            i += step;
        }
        trimmed_mean_80(&mut active_errs)
    };

    (active_trim, full_trim)
}

/// 双向纵向滚动检测（支持向上 `-dy` 与向下 `+dy`，单帧最高支持 88% 视口位移）。
/// 返回 `Some((signed_dy, active_err))`。
#[allow(clippy::too_many_arguments)]
pub fn find_vertical_shift_signed(
    prev: &[u8],
    next: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    header: usize,
    footer: usize,
) -> Option<(i32, f32)> {
    let mw = match_width(width);
    let top = header;
    let bot = height.saturating_sub(footer);
    if bot <= top + 20 || mw < 8 {
        return None;
    }
    let vh = bot - top;
    if frame_diff_ratio(prev, next, width, height, stride) < 0.0012 {
        return None;
    }

    let sigs_a = build_row_sigs(prev, 0, mw, height, stride);
    let sigs_b = build_row_sigs(next, 0, mw, height, stride);
    let max_e = sigs_a[top..bot]
        .iter()
        .chain(&sigs_b[top..bot])
        .map(|s| s.energy)
        .max()
        .unwrap_or(0);
    let active_thresh = (max_e / 10).max((mw / 24) as u32).max(4);
    let energy_scale = 18.0 / max_e.max(1) as f32;

    let min_ov = (vh / 8).clamp(16, 40).min(vh.saturating_sub(4));
    let max_shift = ((vh * 88) / 100).min(vh.saturating_sub(min_ov));
    if max_shift < 2 {
        return None;
    }

    let mut pos_cands: Vec<(i32, f32)> = Vec::with_capacity(14);
    let mut neg_cands: Vec<(i32, f32)> = Vec::with_capacity(14);
    for s in 2..=(max_shift as i32) {
        let sc_pos = score_1d_shift(&sigs_a, &sigs_b, top, bot, s, active_thresh, energy_scale);
        push_top_k(&mut pos_cands, 12, (s, sc_pos));
        let sc_neg = score_1d_shift(&sigs_a, &sigs_b, top, bot, -s, active_thresh, energy_scale);
        push_top_k(&mut neg_cands, 12, (-s, sc_neg));
    }

    let mut verify = Vec::with_capacity(48);
    for &(s, _) in pos_cands.iter().chain(&neg_cands) {
        verify.push(s);
    }
    for &(s, _) in pos_cands.iter().take(4).chain(neg_cands.iter().take(4)) {
        for delta in [-1i32, 1i32] {
            let c = s + delta;
            let abs_c = c.unsigned_abs() as usize;
            if abs_c >= 2 && abs_c <= max_shift && !verify.contains(&c) {
                verify.push(c);
            }
        }
    }

    let mut best_s = 0i32;
    let mut best_score = f32::MAX;
    let mut best_active = f32::MAX;
    let mut best_full = f32::MAX;
    for s in verify {
        let (act, full) = eval_vertical_2d(
            prev,
            next,
            &sigs_a,
            &sigs_b,
            active_thresh,
            top,
            bot,
            0,
            mw,
            stride,
            s,
        );
        let comb = act * 0.72 + full * 0.28;
        if comb < best_score {
            best_score = comb;
            best_active = act;
            best_full = full;
            best_s = s;
        }
    }

    if best_s == 0 {
        return None;
    }

    let (zero_active, _zero_full) = eval_vertical_2d(
        prev,
        next,
        &sigs_a,
        &sigs_b,
        active_thresh,
        top,
        bot,
        0,
        mw,
        stride,
        0,
    );
    let ov = vh - best_s.unsigned_abs() as usize;
    let accepted = if ov < 56 {
        best_full <= 11.5
            && best_active <= 16.5
            && (best_active < zero_active * 0.62 || (best_active <= 3.0 && zero_active >= 3.5))
    } else {
        best_full <= 16.5
            && best_active <= 24.0
            && (best_active < zero_active * 0.76
                || (best_active <= 4.0 && best_full <= 4.0 && zero_active >= 4.0))
    };
    if accepted {
        Some((best_s, best_active))
    } else {
        None
    }
}

/// 兼容旧调用的向下滚动检测封装（返回非负向下像素位移）。
#[cfg(test)]
pub fn find_vertical_shift(
    prev: &[u8],
    next: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    header: usize,
    footer: usize,
) -> usize {
    find_vertical_shift_signed(prev, next, width, height, stride, header, footer)
        .filter(|&(dy, _)| dy > 0)
        .map(|(dy, _)| dy as usize)
        .unwrap_or(0)
}

/// 双向横向滚动/拖动检测（支持向左 `-dx` 与向右 `+dx`，单帧最高支持 88% 视口位移）。
/// 返回 `Some((signed_dx, active_err))`。
#[allow(clippy::too_many_arguments)]
pub fn find_horizontal_shift_signed(
    prev: &[u8],
    next: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    left: usize,
    right: usize,
) -> Option<(i32, f32)> {
    let mh = match_height(height);
    let x_left = left;
    let x_right = width.saturating_sub(right);
    if x_right <= x_left + 20 || mh < 8 {
        return None;
    }
    let vw = x_right - x_left;
    if frame_diff_ratio(prev, next, width, height, stride) < 0.0012 {
        return None;
    }

    let sigs_a = build_col_sigs(prev, 0, mh, width, stride);
    let sigs_b = build_col_sigs(next, 0, mh, width, stride);
    let max_e = sigs_a[x_left..x_right]
        .iter()
        .chain(&sigs_b[x_left..x_right])
        .map(|s| s.energy)
        .max()
        .unwrap_or(0);
    let active_thresh = (max_e / 10).max((mh / 24) as u32).max(4);
    let energy_scale = 18.0 / max_e.max(1) as f32;

    let min_ov = (vw / 8).clamp(16, 40).min(vw.saturating_sub(4));
    let max_shift = ((vw * 88) / 100).min(vw.saturating_sub(min_ov));
    if max_shift < 2 {
        return None;
    }

    let mut pos_cands: Vec<(i32, f32)> = Vec::with_capacity(14);
    let mut neg_cands: Vec<(i32, f32)> = Vec::with_capacity(14);
    for s in 2..=(max_shift as i32) {
        let sc_pos =
            score_1d_shift(&sigs_a, &sigs_b, x_left, x_right, s, active_thresh, energy_scale);
        push_top_k(&mut pos_cands, 12, (s, sc_pos));
        let sc_neg =
            score_1d_shift(&sigs_a, &sigs_b, x_left, x_right, -s, active_thresh, energy_scale);
        push_top_k(&mut neg_cands, 12, (-s, sc_neg));
    }

    let mut verify = Vec::with_capacity(48);
    for &(s, _) in pos_cands.iter().chain(&neg_cands) {
        verify.push(s);
    }
    for &(s, _) in pos_cands.iter().take(4).chain(neg_cands.iter().take(4)) {
        for delta in [-1i32, 1i32] {
            let c = s + delta;
            let abs_c = c.unsigned_abs() as usize;
            if abs_c >= 2 && abs_c <= max_shift && !verify.contains(&c) {
                verify.push(c);
            }
        }
    }

    let mut best_s = 0i32;
    let mut best_score = f32::MAX;
    let mut best_active = f32::MAX;
    let mut best_full = f32::MAX;
    for s in verify {
        let (act, full) = eval_horizontal_2d(
            prev,
            next,
            &sigs_a,
            &sigs_b,
            active_thresh,
            x_left,
            x_right,
            0,
            mh,
            stride,
            s,
        );
        let comb = act * 0.72 + full * 0.28;
        if comb < best_score {
            best_score = comb;
            best_active = act;
            best_full = full;
            best_s = s;
        }
    }

    if best_s == 0 {
        return None;
    }

    let (zero_active, _zero_full) = eval_horizontal_2d(
        prev,
        next,
        &sigs_a,
        &sigs_b,
        active_thresh,
        x_left,
        x_right,
        0,
        mh,
        stride,
        0,
    );
    let ov = vw - best_s.unsigned_abs() as usize;
    let accepted = if ov < 56 {
        best_full <= 11.5
            && best_active <= 16.5
            && (best_active < zero_active * 0.62 || (best_active <= 3.0 && zero_active >= 3.5))
    } else {
        best_full <= 16.5
            && best_active <= 24.0
            && (best_active < zero_active * 0.76
                || (best_active <= 4.0 && best_full <= 4.0 && zero_active >= 4.0))
    };
    if accepted {
        Some((best_s, best_active))
    } else {
        None
    }
}

/// 兼容旧调用的向右滚动检测封装（返回非负向右像素位移）。
#[cfg(test)]
pub fn find_horizontal_shift(
    prev: &[u8],
    next: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    right: usize,
) -> usize {
    find_horizontal_shift_signed(prev, next, width, height, stride, 0, right)
        .filter(|&(dx, _)| dx > 0)
        .map(|(dx, _)| dx as usize)
        .unwrap_or(0)
}

/// 盒滤波下采样灰度图，消除细文字/网格的高频走样，供任意 2D 斜向拖动粗检使用（耗时 < 1ms）。
#[allow(clippy::too_many_arguments)]
fn downsample_luma(
    buf: &[u8],
    x0: usize,
    y0: usize,
    cw: usize,
    ch: usize,
    stride: usize,
    ds: usize,
) -> (usize, usize, Vec<u8>) {
    let dw = cw / ds;
    let dh = ch / ds;
    let mut out = vec![0u8; dw * dh];
    let cell_px = (ds * ds).max(1) as u32;
    for gy in 0..dh {
        let sy0 = y0 + gy * ds;
        for gx in 0..dw {
            let sx0 = x0 + gx * ds;
            let mut sum = 0u32;
            for ky in 0..ds {
                let row = (sy0 + ky) * stride;
                for kx in 0..ds {
                    let o = row + (sx0 + kx) * 4;
                    if o + 4 <= buf.len() {
                        sum += luma(buf, o) as u32;
                    }
                }
            }
            out[gy * dw + gx] = (sum / cell_px) as u8;
        }
    }
    (dw, dh, out)
}

#[allow(clippy::too_many_arguments)]
fn eval_2d_full_res(
    prev: &[u8],
    next: &[u8],
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    stride: usize,
    dx: i32,
    dy: i32,
) -> f32 {
    let cw = x1.saturating_sub(x0) as i32;
    let ch = y1.saturating_sub(y0) as i32;
    let ax0 = x0 as i32 + dx.max(0);
    let bx0 = x0 as i32 + (-dx).max(0);
    let ay0 = y0 as i32 + dy.max(0);
    let by0 = y0 as i32 + (-dy).max(0);
    let ov_w = cw - dx.abs();
    let ov_h = ch - dy.abs();
    if ov_w < 24 || ov_h < 24 {
        return 255.0;
    }
    let nx = 14usize.min(ov_w as usize);
    let ny = 14usize.min(ov_h as usize);
    let mut errs = Vec::with_capacity(nx * ny);
    for iy in 0..ny {
        let py = (iy * (ov_h as usize - 1)) / (ny - 1).max(1);
        let row_a = (ay0 as usize + py) * stride;
        let row_b = (by0 as usize + py) * stride;
        for ix in 0..nx {
            let px = (ix * (ov_w as usize - 1)) / (nx - 1).max(1);
            let oa = row_a + (ax0 as usize + px) * 4;
            let ob = row_b + (bx0 as usize + px) * 4;
            if oa + 4 <= prev.len() && ob + 4 <= next.len() {
                let d = (prev[oa].abs_diff(next[ob]) as u32
                    + prev[oa + 1].abs_diff(next[ob + 1]) as u32
                    + prev[oa + 2].abs_diff(next[ob + 2]) as u32) as f32
                    / 3.0;
                errs.push(d);
            }
        }
    }
    trimmed_mean_80(&mut errs)
}

/// 2D 粗到精全向位移检测（支持地图/画布/大图的任意斜向鼠标拖动）。
#[allow(clippy::too_many_arguments)]
fn find_2d_shift(
    prev: &[u8],
    next: &[u8],
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    stride: usize,
) -> Option<(i32, i32, f32)> {
    let cw = x1.saturating_sub(x0);
    let ch = y1.saturating_sub(y0);
    if cw < 48 || ch < 48 {
        return None;
    }
    let ds = (cw.max(ch) / 64).clamp(3, 8);
    let (dw, dh, la) = downsample_luma(prev, x0, y0, cw, ch, stride, ds);
    let (_, _, lb) = downsample_luma(next, x0, y0, cw, ch, stride, ds);
    if dw < 12 || dh < 12 {
        return None;
    }

    let max_dx = ((dw * 7) / 10).min(dw.saturating_sub(6)) as i32;
    let max_dy = ((dh * 7) / 10).min(dh.saturating_sub(6)) as i32;
    if max_dx < 1 || max_dy < 1 {
        return None;
    }

    let coarse_err = |cdx: i32, cdy: i32| -> f32 {
        let ax0 = cdx.max(0) as usize;
        let bx0 = (-cdx).max(0) as usize;
        let ay0 = cdy.max(0) as usize;
        let by0 = (-cdy).max(0) as usize;
        let ov_w = dw as i32 - cdx.abs();
        let ov_h = dh as i32 - cdy.abs();
        if ov_w < 6 || ov_h < 6 {
            return f32::MAX;
        }
        let step_x = (ov_w as usize / 14).max(1);
        let step_y = (ov_h as usize / 14).max(1);
        let mut sum = 0u32;
        let mut cnt = 0u32;
        let mut py = 0usize;
        while py < ov_h as usize {
            let ra = (ay0 + py) * dw;
            let rb = (by0 + py) * dw;
            let mut px = 0usize;
            while px < ov_w as usize {
                sum += la[ra + ax0 + px].abs_diff(lb[rb + bx0 + px]) as u32;
                cnt += 1;
                px += step_x;
            }
            py += step_y;
        }
        if cnt == 0 {
            f32::MAX
        } else {
            sum as f32 / cnt as f32
        }
    };

    // 粗网格步长 1 完整扫描全平面（64px 级图全扫耗时 < 1ms，绝不漏掉奇偶位移）
    let mut peaks: Vec<(i32, i32, f32)> = Vec::with_capacity(8);
    for cdy in -max_dy..=max_dy {
        for cdx in -max_dx..=max_dx {
            if cdx == 0 && cdy == 0 {
                continue;
            }
            let e = coarse_err(cdx, cdy);
            if peaks.len() < 6 {
                peaks.push((cdx, cdy, e));
                peaks.sort_by(|a, b| a.2.total_cmp(&b.2));
            } else if e < peaks[5].2 {
                peaks[5] = (cdx, cdy, e);
                peaks.sort_by(|a, b| a.2.total_cmp(&b.2));
            }
        }
    }
    if peaks.first().is_none_or(|p| p.2 > 28.0) {
        return None;
    }

    // 对前 4 个粗峰做全分辨率 2D 精炼（步长 2 粗搜 + 5×5 步长 1 精搜，精确命中任意非整倍像素）
    let mut best_dx = 0i32;
    let mut best_dy = 0i32;
    let mut best_err = f32::MAX;
    let r = ds as i32;
    for &(cx, cy, _) in peaks.iter().take(4) {
        let base_dx = cx * ds as i32;
        let base_dy = cy * ds as i32;
        let mut mid_dx = base_dx;
        let mut mid_dy = base_dy;
        let mut mid_err = f32::MAX;
        let mut oy = -r;
        while oy <= r {
            let mut ox = -r;
            while ox <= r {
                let cdx = base_dx + ox;
                let cdy = base_dy + oy;
                if cdx != 0 || cdy != 0 {
                    let e = eval_2d_full_res(prev, next, x0, y0, x1, y1, stride, cdx, cdy);
                    if e < mid_err {
                        mid_err = e;
                        mid_dx = cdx;
                        mid_dy = cdy;
                    }
                }
                ox += 2;
            }
            oy += 2;
        }
        for oy in -2..=2 {
            for ox in -2..=2 {
                let cdx = mid_dx + ox;
                let cdy = mid_dy + oy;
                if cdx == 0 && cdy == 0 {
                    continue;
                }
                let e = eval_2d_full_res(prev, next, x0, y0, x1, y1, stride, cdx, cdy);
                if e < best_err {
                    best_err = e;
                    best_dx = cdx;
                    best_dy = cdy;
                }
            }
        }
    }

    if best_dx == 0 && best_dy == 0 {
        return None;
    }
    let zero_err = eval_2d_full_res(prev, next, x0, y0, x1, y1, stride, 0, 0);
    if best_err <= 17.5 && (best_err < zero_err * 0.68 || (best_err <= 3.5 && zero_err >= 4.0)) {
        Some((best_dx, best_dy, best_err))
    } else {
        None
    }
}

/// 统一全方向位移检测：自动识别粘性顶/底/左右栏，支持上下滚动、左右滚动与任意 2D 拖动。
pub fn find_scroll_shift(
    prev: &[u8],
    next: &[u8],
    width: usize,
    height: usize,
    stride: usize,
) -> Option<ScrollMatch> {
    if frame_diff_ratio(prev, next, width, height, stride) < 0.0012 {
        return None;
    }
    let header = leading_equal_rows(prev, next, width, height, stride);
    let footer = trailing_equal_rows(prev, next, width, height, stride);
    let left = leading_equal_cols(prev, next, width, height, stride);
    let right = trailing_equal_cols(prev, next, width, height, stride);

    let v = find_vertical_shift_signed(prev, next, width, height, stride, header, footer);
    let h = find_horizontal_shift_signed(prev, next, width, height, stride, left, right);

    let best_1d = match (v, h) {
        (Some((dy, ve)), Some((dx, he))) => {
            if ve <= he {
                Some((0, dy, ve))
            } else {
                Some((dx, 0, he))
            }
        }
        (Some((dy, ve)), None) => Some((0, dy, ve)),
        (None, Some((dx, he))) => Some((dx, 0, he)),
        (None, None) => None,
    };

    // 纯上下或纯左右已经高度贴合时直接返回，免去 2D 搜索开销
    if let Some((dx, dy, err)) = best_1d {
        if err <= 9.5 {
            return Some(ScrollMatch {
                dx,
                dy,
                header,
                footer,
                left,
                right,
            });
        }
    }

    // 尝试 2D 任意方向拖动匹配（比如斜向拖拽地图/画布/表格）
    let x0 = left;
    let x1 = match_width(width).min(width.saturating_sub(right));
    let y0 = header;
    let y1 = match_height(height).min(height.saturating_sub(footer));
    if let Some((dx2, dy2, err2)) = find_2d_shift(prev, next, x0, y0, x1, y1, stride) {
        let use_2d = match best_1d {
            Some((_, _, err1)) => err2 + 1.5 < err1,
            None => true,
        };
        if use_2d {
            return Some(ScrollMatch {
                dx: dx2,
                dy: dy2,
                header,
                footer,
                left,
                right,
            });
        }
    }

    best_1d.map(|(dx, dy, _)| ScrollMatch {
        dx,
        dy,
        header,
        footer,
        left,
        right,
    })
}

/// 动态四向扩展拼接画布（BGRA 32bpp 紧密排列）。
/// 支持向上、向下、向左、向右及任意 2D 拖动无缝扩展，并实时跟踪视口位置，
/// 允许用户回滚/回拖而不会产生重影或重复拼接。
pub struct ScrollCanvas {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
    pub frame_w: i32,
    pub frame_h: i32,
    pub cur_x: i32,
    pub cur_y: i32,
    pub first_x: i32,
    pub first_y: i32,
    pub header_px: i32,
    pub footer_px: i32,
    pub left_px: i32,
    pub right_px: i32,
    bg_fill: [u8; 4],
}

const MAX_CANVAS_DIM: i32 = 16_384;
const MAX_CANVAS_PIXELS: u64 = 50_000_000;

impl ScrollCanvas {
    pub fn new(first_bgra: &[u8], width: u32, height: u32, stride: usize) -> Self {
        let fw = width.max(1) as i32;
        let fh = height.max(1) as i32;
        let row_bytes = fw as usize * 4;
        let mut pixels = vec![0u8; row_bytes * fh as usize];
        for y in 0..fh as usize {
            let src = y * stride;
            let dst = y * row_bytes;
            if src + row_bytes <= first_bgra.len() {
                pixels[dst..dst + row_bytes]
                    .copy_from_slice(&first_bgra[src..src + row_bytes]);
            }
        }
        // 取首帧左上角作为 2D 斜向扩展未覆盖边角的自然底色
        let bg_fill = if pixels.len() >= 4 {
            [pixels[0], pixels[1], pixels[2], 255]
        } else {
            [245, 245, 245, 255]
        };
        Self {
            width: fw,
            height: fh,
            pixels,
            frame_w: fw,
            frame_h: fh,
            cur_x: 0,
            cur_y: 0,
            first_x: 0,
            first_y: 0,
            header_px: 0,
            footer_px: 0,
            left_px: 0,
            right_px: 0,
            bg_fill,
        }
    }

    /// 把当前视口重定位回首帧坐标（当用户快速跳回起始位置时触发恢复）。
    pub fn reanchor_to_first(&mut self) {
        self.cur_x = self.first_x;
        self.cur_y = self.first_y;
    }

    /// 将新帧按对齐结果 `m` 融进四向扩展画布。返回画布是否发生了扩展（或新内容覆盖）。
    pub fn apply_frame(&mut self, fresh_bgra: &[u8], stride: usize, m: ScrollMatch) -> bool {
        if m.dx == 0 && m.dy == 0 {
            return false;
        }
        // 仅在对应方向发生真实运动时学习粘性顶/底/侧栏厚度，避免把静止方向误算为粘性栏
        if m.dy != 0 {
            let h_cap = self.frame_h / 3;
            let hdr = (m.header as i32).min(h_cap);
            let ftr = (m.footer as i32).min(h_cap);
            if (self.header_px == 0 && hdr > 0) || hdr < self.header_px {
                self.header_px = hdr;
            }
            if (self.footer_px == 0 && ftr > 0) || ftr < self.footer_px {
                self.footer_px = ftr;
            }
        }
        if m.dx != 0 {
            let w_cap = self.frame_w / 3;
            let lft = (m.left as i32).min(w_cap);
            let rgt = (m.right as i32).min(w_cap);
            if (self.left_px == 0 && lft > 0) || lft < self.left_px {
                self.left_px = lft;
            }
            if (self.right_px == 0 && rgt > 0) || rgt < self.right_px {
                self.right_px = rgt;
            }
        }

        let target_x = self.cur_x + m.dx;
        let target_y = self.cur_y + m.dy;

        let mut exp_left = (-target_x).max(0);
        let mut exp_top = (-target_y).max(0);
        let mut exp_right = (target_x + self.frame_w - self.width).max(0);
        let mut exp_bottom = (target_y + self.frame_h - self.height).max(0);

        // 限制最大宽高与总像素（防止极端无限长页耗尽内存）
        let max_add_w = (MAX_CANVAS_DIM - self.width).max(0);
        if exp_left + exp_right > max_add_w {
            if exp_left > 0 {
                exp_left = exp_left.min(max_add_w);
                exp_right = (max_add_w - exp_left).min(exp_right);
            } else {
                exp_right = exp_right.min(max_add_w);
            }
        }
        let max_add_h = (MAX_CANVAS_DIM - self.height).max(0);
        if exp_top + exp_bottom > max_add_h {
            if exp_top > 0 {
                exp_top = exp_top.min(max_add_h);
                exp_bottom = (max_add_h - exp_top).min(exp_bottom);
            } else {
                exp_bottom = exp_bottom.min(max_add_h);
            }
        }

        let new_w = self.width + exp_left + exp_right;
        let new_h = self.height + exp_top + exp_bottom;
        if (new_w as u64) * (new_h as u64) > MAX_CANVAS_PIXELS {
            // 超出像素上限时不再继续扩布，但仍跟踪视口位置
            self.cur_x = target_x.clamp(0, (self.width - self.frame_w).max(0));
            self.cur_y = target_y.clamp(0, (self.height - self.frame_h).max(0));
            return false;
        }

        let grew = exp_left > 0 || exp_top > 0 || exp_right > 0 || exp_bottom > 0;
        if grew {
            let mut next_px = vec![0u8; new_w as usize * new_h as usize * 4];
            for px in next_px.as_chunks_mut::<4>().0 {
                *px = self.bg_fill;
            }
            let old_stride = self.width as usize * 4;
            let new_stride = new_w as usize * 4;
            for y in 0..self.height as usize {
                let src = y * old_stride;
                let dst = (y + exp_top as usize) * new_stride + exp_left as usize * 4;
                next_px[dst..dst + old_stride].copy_from_slice(&self.pixels[src..src + old_stride]);
            }
            self.pixels = next_px;
            self.width = new_w;
            self.height = new_h;
            self.cur_x += exp_left;
            self.cur_y += exp_top;
            self.first_x += exp_left;
            self.first_y += exp_top;
        }

        let nx = (self.cur_x + m.dx).clamp(0, (self.width - self.frame_w).max(0));
        let ny = (self.cur_y + m.dy).clamp(0, (self.height - self.frame_h).max(0));
        self.cur_x = nx;
        self.cur_y = ny;

        if grew {
            // 仅把内容区（去除粘性顶/底/侧栏）贴入画布，自动覆盖旧边界上的粘性栏
            let cx0 = self.left_px.clamp(0, self.frame_w - 1);
            let cx1 = (self.frame_w - self.right_px).clamp(cx0 + 1, self.frame_w);
            let cy0 = self.header_px.clamp(0, self.frame_h - 1);
            let cy1 = (self.frame_h - self.footer_px).clamp(cy0 + 1, self.frame_h);
            self.blit_subrect(fresh_bgra, stride, cx0, cy0, cx1, cy1, nx + cx0, ny + cy0);

            // 若当前视口贴在画布最顶/最底/最左/最右边缘，则将对应粘性栏只保留唯一一份在最外沿
            if ny == 0 && self.header_px > 0 {
                self.blit_subrect(fresh_bgra, stride, 0, 0, self.frame_w, self.header_px, nx, 0);
            }
            if ny + self.frame_h == self.height && self.footer_px > 0 {
                let fy0 = self.frame_h - self.footer_px;
                self.blit_subrect(
                    fresh_bgra,
                    stride,
                    0,
                    fy0,
                    self.frame_w,
                    self.frame_h,
                    nx,
                    self.height - self.footer_px,
                );
            }
            if nx == 0 && self.left_px > 0 {
                self.blit_subrect(fresh_bgra, stride, 0, 0, self.left_px, self.frame_h, 0, ny);
            }
            if nx + self.frame_w == self.width && self.right_px > 0 {
                let rx0 = self.frame_w - self.right_px;
                self.blit_subrect(
                    fresh_bgra,
                    stride,
                    rx0,
                    0,
                    self.frame_w,
                    self.frame_h,
                    self.width - self.right_px,
                    ny,
                );
            }
        }

        grew
    }

    #[allow(clippy::too_many_arguments)]
    fn blit_subrect(
        &mut self,
        src_bgra: &[u8],
        src_stride: usize,
        sx0: i32,
        sy0: i32,
        sx1: i32,
        sy1: i32,
        dx0: i32,
        dy0: i32,
    ) {
        let copy_w = (sx1 - sx0).min(self.width - dx0).max(0) as usize;
        let copy_h = (sy1 - sy0).min(self.height - dy0).max(0) as usize;
        if copy_w == 0 || copy_h == 0 || dx0 < 0 || dy0 < 0 {
            return;
        }
        let dst_stride = self.width as usize * 4;
        let row_bytes = copy_w * 4;
        for row in 0..copy_h {
            let s_off = (sy0 as usize + row) * src_stride + sx0 as usize * 4;
            let d_off = (dy0 as usize + row) * dst_stride + dx0 as usize * 4;
            if s_off + row_bytes <= src_bgra.len() && d_off + row_bytes <= self.pixels.len() {
                self.pixels[d_off..d_off + row_bytes]
                    .copy_from_slice(&src_bgra[s_off..s_off + row_bytes]);
            }
        }
    }

    /// 生成紧凑缩略图 BGRA 供侧边预览卡片极速绘制（避免大尺寸长图 GDI StretchBlt 掉帧）。
    pub fn build_preview_bgra(&self, max_w: u32, max_h: u32) -> (u32, u32, Vec<u8>) {
        let sw = self.width.max(1) as u32;
        let sh = self.height.max(1) as u32;
        let scale = (max_w as f32 / sw as f32)
            .min(max_h as f32 / sh as f32)
            .min(1.0);
        let dw = ((sw as f32 * scale).round() as u32).max(1);
        let dh = ((sh as f32 * scale).round() as u32).max(1);
        let mut out = vec![0u8; dw as usize * dh as usize * 4];
        let src_stride = sw as usize * 4;
        let dst_stride = dw as usize * 4;
        for dy in 0..dh as usize {
            let sy = ((dy as u64 * sh as u64) / dh as u64).min(sh as u64 - 1) as usize;
            let s_row = sy * src_stride;
            let d_row = dy * dst_stride;
            for dx in 0..dw as usize {
                let sx = ((dx as u64 * sw as u64) / dw as u64).min(sw as u64 - 1) as usize;
                let so = s_row + sx * 4;
                let do_ = d_row + dx * 4;
                out[do_..do_ + 4].copy_from_slice(&self.pixels[so..so + 4]);
            }
        }
        (dw, dh, out)
    }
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

    fn make_2d_map(height: usize, width: usize) -> Vec<u8> {
        let mut out = vec![240u8; height * width * 4];
        for y in 0..height {
            for x in 0..width {
                let o = (y * width + x) * 4;
                let bx = x / 32;
                let by = y / 32;
                let pat = ((x * 5 + y * 3 + bx * 17 + by * 29) % 19) < 7;
                if pat {
                    out[o] = ((bx * 41 + y * 3) % 210) as u8;
                    out[o + 1] = ((by * 53 + x * 5) % 210) as u8;
                    out[o + 2] = (((bx ^ by) * 67 + x + y) % 210) as u8;
                }
                out[o + 3] = 255;
            }
        }
        out
    }

    fn crop_2d(scene: &[u8], full_w: usize, x0: usize, y0: usize, w: usize, h: usize) -> Vec<u8> {
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            let src = ((y0 + y) * full_w + x0) * 4;
            let dst = y * w * 4;
            out[dst..dst + w * 4].copy_from_slice(&scene[src..src + w * 4]);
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
    fn fast_scroll_up_to_80_percent_and_hover_outlier_still_align() {
        let w = 260;
        let h = 300;
        let stride = w * 4;
        let scene = make_doc_scene(900, w);
        let prev = slice_rows(&scene, stride, 0, h);
        // 单帧狂滚 236px（约 79% 视口高度），并在局部叠加悬停高亮干扰块
        let mut next = slice_rows(&scene, stride, 236, h);
        for y in 12..22 {
            for x in 20..200 {
                let o = y * stride + x * 4;
                next[o] = 250;
                next[o + 1] = 210;
                next[o + 2] = 180;
            }
        }
        let m = find_scroll_shift(&prev, &next, w, h, stride).expect("高速滚动应能对齐");
        assert_eq!(m.dx, 0);
        assert_eq!(m.dy, 236);
    }

    #[test]
    fn bidirectional_up_down_left_right_and_2d_drag_stitch_canvas() {
        let full_w = 520;
        let full_h = 520;
        let map = make_2d_map(full_h, full_w);
        let vw = 200;
        let vh = 200;
        let stride = vw * 4;

        // 从中间 (160, 160) 开始：先向上滚 90px，再向下回滚并越过起点 110px，再向左拖 85px，再向右拖并斜向拖
        let f0 = crop_2d(&map, full_w, 160, 160, vw, vh);
        let f_up = crop_2d(&map, full_w, 160, 70, vw, vh);
        let f_left = crop_2d(&map, full_w, 75, 70, vw, vh);
        let f_diag = crop_2d(&map, full_w, 145, 130, vw, vh);

        let m_up = find_scroll_shift(&f0, &f_up, vw, vh, stride).expect("向上滚动应识别");
        assert_eq!((m_up.dx, m_up.dy), (0, -90));

        let m_left = find_scroll_shift(&f_up, &f_left, vw, vh, stride).expect("向左拖动应识别");
        assert_eq!((m_left.dx, m_left.dy), (-85, 0));

        let m_diag = find_scroll_shift(&f_left, &f_diag, vw, vh, stride).expect("2D 斜向拖动应识别");
        assert_eq!((m_diag.dx, m_diag.dy), (70, 60));

        let mut canvas = ScrollCanvas::new(&f0, vw as u32, vh as u32, stride);
        assert!(canvas.apply_frame(&f_up, stride, m_up));
        assert_eq!((canvas.width, canvas.height), (200, 290));
        assert_eq!((canvas.cur_x, canvas.cur_y), (0, 0));

        assert!(canvas.apply_frame(&f_left, stride, m_left));
        assert_eq!((canvas.width, canvas.height), (285, 290));
        assert_eq!((canvas.cur_x, canvas.cur_y), (0, 0));

        // 拖回已有画布内部区域，不应重复扩布，但当前坐标精准跟踪
        assert!(!canvas.apply_frame(&f_diag, stride, m_diag));
        assert_eq!((canvas.width, canvas.height), (285, 290));
        assert_eq!((canvas.cur_x, canvas.cur_y), (70, 60));
    }

    #[test]
    fn sparse_white_markdown_page_aligns_precisely() {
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
