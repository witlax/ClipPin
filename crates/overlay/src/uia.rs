//! 截图自动框选增强：Windows UI Automation（IUIAutomation）+ 子窗口 + 像素卡片边界兜底。
//!
//! 解决旧版只靠 `EnumWindows` 只能框住顶层整窗、无法识别应用内部卡片/面板/控件的问题：
//! - 截屏启动后画面已冻结，每个顶层窗口只在后台线程做一次带时间预算的 UIA 树扫描；
//! - 扫描完成后缓存为局部坐标矩形表，`WM_MOUSEMOVE` 阶段做纯内存 O(N) 命中，零卡顿；
//! - 支持嵌套层级栈（小控件 → 卡片 → 面板 → 整窗），滚轮可逐层放大/缩小选区（对齐 PixPin）；
//! - 对未暴露 UIA 树的自绘/Canvas 界面，额外提供毫秒级像素边界卡片探测兜底。

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, IUIAutomationElement};
use windows_sys::Win32::Foundation::{HWND as SysHwnd, LPARAM, RECT as SysRect};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetWindowRect, IsWindowVisible, PostMessageW, WM_APP,
};

pub type Rect = (i32, i32, i32, i32);

/// 后台 UIA 扫描完成后投递给覆盖层窗口的刷新消息。
pub const WM_UIA_READY: u32 = WM_APP + 11;

const MAX_DEPTH: usize = 10;
const MAX_NODES: usize = 900;
const SCAN_BUDGET: Duration = Duration::from_millis(260);
const MIN_ELEM_W: i32 = 16;
const MIN_ELEM_H: i32 = 16;

enum ScanState {
    Pending,
    Ready(Vec<Rect>),
}

static CACHE: OnceLock<Mutex<HashMap<isize, ScanState>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<isize, ScanState>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 返回当前光标下所有命中的候选区域栈（按面积从小到大：控件 → 卡片 → 面板 → 整窗）。
/// 首次进入某顶层窗口时立即返回 `[win_rect]` 并异步启动一次后台 UIA 扫描，绝不阻塞鼠标移动。
pub fn query_stack(
    target_hwnd: isize,
    win_rect: Rect,
    cursor: (i32, i32),
    origin: (i32, i32),
    notify_hwnd: isize,
) -> (Vec<Rect>, bool) {
    let mut cached: Option<Vec<Rect>> = None;
    let mut should_spawn = false;

    if let Ok(mut map) = cache().lock() {
        match map.get(&target_hwnd) {
            Some(ScanState::Ready(rects)) => {
                cached = Some(rects.clone());
            }
            Some(ScanState::Pending) => {}
            None => {
                map.insert(target_hwnd, ScanState::Pending);
                should_spawn = true;
            }
        }
    }

    if should_spawn && target_hwnd != 0 {
        std::thread::spawn(move || {
            let rects = scan_window_elements(target_hwnd, win_rect, origin);
            if let Ok(mut map) = cache().lock() {
                map.insert(target_hwnd, ScanState::Ready(rects));
            }
            if notify_hwnd != 0 {
                unsafe {
                    PostMessageW(notify_hwnd as SysHwnd, WM_UIA_READY, 0, 0);
                }
            }
        });
    }

    if let Some(rects) = cached {
        (build_hit_stack(&rects, win_rect, cursor), true)
    } else {
        (vec![win_rect], false)
    }
}

/// 纯函数：从窗口所有候选矩形中筛出包含 `cursor` 的嵌套栈，按面积从小到大排序并去重。
pub fn build_hit_stack(rects: &[Rect], win_rect: Rect, cursor: (i32, i32)) -> Vec<Rect> {
    let mut hits: Vec<Rect> = rects
        .iter()
        .copied()
        .filter(|r| contains(*r, cursor) && rect_area(*r) > 0)
        .collect();
    hits.push(win_rect);
    hits.sort_by_key(|r| rect_area(*r));

    // 去重：相邻两层四边差距都 <= 6px 时保留外框（更贴合卡片真实边界，不落进内边距里）
    let mut dedup: Vec<Rect> = Vec::with_capacity(hits.len());
    for r in hits {
        if let Some(prev) = dedup.last_mut() {
            let same = (prev.0 - r.0).abs() <= 6
                && (prev.1 - r.1).abs() <= 6
                && (prev.2 - r.2).abs() <= 6
                && (prev.3 - r.3).abs() <= 6;
            if same {
                *prev = r;
                continue;
            }
        }
        dedup.push(r);
    }
    dedup
}

fn contains(r: Rect, pt: (i32, i32)) -> bool {
    pt.0 >= r.0 && pt.0 < r.2 && pt.1 >= r.1 && pt.1 < r.3
}

fn rect_area(r: Rect) -> i64 {
    (r.2 - r.0).max(0) as i64 * (r.3 - r.1).max(0) as i64
}

fn clip_rect(r: Rect, bounds: Rect) -> Option<Rect> {
    let x0 = r.0.max(bounds.0);
    let y0 = r.1.max(bounds.1);
    let x1 = r.2.min(bounds.2);
    let y1 = r.3.min(bounds.3);
    if x1 - x0 >= MIN_ELEM_W && y1 - y0 >= MIN_ELEM_H {
        Some((x0, y0, x1, y1))
    } else {
        None
    }
}

/// 在后台线程上扫描一个顶层窗口的 UIA 控件树 + Win32 子窗口。
fn scan_window_elements(target_hwnd: isize, win_rect: Rect, origin: (i32, i32)) -> Vec<Rect> {
    let mut out = collect_child_hwnds(target_hwnd, win_rect, origin);
    let uia_rects = scan_uia_tree(target_hwnd, win_rect, origin);
    out.extend(uia_rects);

    // 精确去重（2px 内）并按面积升序排列
    out.sort_by_key(|r| (rect_area(*r), r.0, r.1));
    let mut unique: Vec<Rect> = Vec::with_capacity(out.len());
    for r in out {
        let dup = unique.iter().rev().take(8).any(|u| {
            (u.0 - r.0).abs() <= 2
                && (u.1 - r.1).abs() <= 2
                && (u.2 - r.2).abs() <= 2
                && (u.3 - r.3).abs() <= 2
        });
        if !dup {
            unique.push(r);
        }
    }
    unique
}

fn scan_uia_tree(target_hwnd: isize, win_rect: Rect, origin: (i32, i32)) -> Vec<Rect> {
    let mut results = Vec::new();
    let deadline = Instant::now() + SCAN_BUDGET;

    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let scan = (|| -> windows::core::Result<()> {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let root = uia.ElementFromHandle(HWND(target_hwnd as *mut core::ffi::c_void))?;
            let walker = uia.ControlViewWalker()?;

            let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
            queue.push_back((root, 0));
            let mut visited = 0usize;

            while let Some((elem, depth)) = queue.pop_front() {
                if visited >= MAX_NODES || Instant::now() >= deadline {
                    break;
                }
                visited += 1;

                if depth > 0 {
                    let offscreen = elem.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false);
                    if offscreen {
                        continue;
                    }
                    if let Ok(br) = elem.CurrentBoundingRectangle() {
                        if let Some(local) = rect_to_local(br, origin, win_rect) {
                            results.push(local);
                        }
                    }
                }

                if depth >= MAX_DEPTH {
                    continue;
                }

                // 遍历直接子节点（每个容器最多展开 48 个，防止超大表格/列表耗尽预算）
                if let Ok(mut child) = walker.GetFirstChildElement(&elem) {
                    let mut count = 0usize;
                    loop {
                        queue.push_back((child.clone(), depth + 1));
                        count += 1;
                        if count >= 48 || visited + queue.len() >= MAX_NODES * 2 {
                            break;
                        }
                        match walker.GetNextSiblingElement(&child) {
                            Ok(next) => child = next,
                            Err(_) => break,
                        }
                    }
                }
            }
            Ok(())
        })();
        let _ = scan;
        if com_ok {
            CoUninitialize();
        }
    }

    results
}

fn rect_to_local(r: RECT, origin: (i32, i32), win_rect: Rect) -> Option<Rect> {
    if r.right <= r.left || r.bottom <= r.top {
        return None;
    }
    let local = (
        r.left - origin.0,
        r.top - origin.1,
        r.right - origin.0,
        r.bottom - origin.1,
    );
    clip_rect(local, win_rect)
}

struct ChildCtx {
    origin: (i32, i32),
    win_rect: Rect,
    out: Vec<Rect>,
}

unsafe extern "system" fn enum_child_proc(hwnd: SysHwnd, lparam: LPARAM) -> i32 {
    let ctx = unsafe { &mut *(lparam as *mut ChildCtx) };
    if ctx.out.len() >= 200 {
        return 0;
    }
    if unsafe { IsWindowVisible(hwnd) } == 0 {
        return 1;
    }
    let mut r: SysRect = unsafe { std::mem::zeroed() };
    if unsafe { GetWindowRect(hwnd, &mut r) } == 0 {
        return 1;
    }
    let local = (
        r.left - ctx.origin.0,
        r.top - ctx.origin.1,
        r.right - ctx.origin.0,
        r.bottom - ctx.origin.1,
    );
    if let Some(clipped) = clip_rect(local, ctx.win_rect) {
        ctx.out.push(clipped);
    }
    1
}

fn collect_child_hwnds(target_hwnd: isize, win_rect: Rect, origin: (i32, i32)) -> Vec<Rect> {
    let mut ctx = ChildCtx {
        origin,
        win_rect,
        out: Vec::new(),
    };
    unsafe {
        EnumChildWindows(
            target_hwnd as SysHwnd,
            Some(enum_child_proc),
            &mut ctx as *mut ChildCtx as LPARAM,
        );
    }
    ctx.out
}

/// 像素级视觉卡片边界探测兜底：
/// 当某些自绘/GPU/网页视图未暴露 UIA 子节点时，从光标出发沿上下左右寻找清晰卡片边框/背景跳变，
/// 能在 <0.3ms 内吸附独立白卡/深卡或分隔面板。
pub fn detect_visual_card(
    bits: &[u8],
    stride: usize,
    cw: i32,
    ch: i32,
    win_rect: Rect,
    cursor: (i32, i32),
) -> Option<Rect> {
    let bounds = (
        win_rect.0.max(0),
        win_rect.1.max(0),
        win_rect.2.min(cw),
        win_rect.3.min(ch),
    );
    if !contains(bounds, cursor) || bounds.2 - bounds.0 < 80 || bounds.3 - bounds.1 < 60 {
        return None;
    }
    let px = |x: i32, y: i32| -> [i32; 3] {
        let i = y as usize * stride + x as usize * 4;
        if i + 2 < bits.len() {
            [bits[i + 2] as i32, bits[i + 1] as i32, bits[i] as i32]
        } else {
            [0, 0, 0]
        }
    };
    let diff = |a: [i32; 3], b: [i32; 3]| -> i32 {
        (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs()
    };

    // 采样光标所在的局部背景基色（避免光标正好压在文字笔画上：取 5 点中位数近似）
    let mut samples = [
        px(cursor.0, cursor.1),
        px((cursor.0 - 3).max(bounds.0), cursor.1),
        px((cursor.0 + 3).min(bounds.2 - 1), cursor.1),
        px(cursor.0, (cursor.1 - 3).max(bounds.1)),
        px(cursor.0, (cursor.1 + 3).min(bounds.3 - 1)),
    ];
    samples.sort_by_key(|c| c[0] + c[1] + c[2]);
    let bg = samples[2];

    const EDGE_THRESH: i32 = 36;
    const LINE_SPAN: i32 = 24;

    // 检查某条水平线 y 在 [x_center-span..x_center+span] 上是否大多偏离 bg（真正卡片边框/外底）
    let is_h_border = |y: i32, cx: i32| -> bool {
        let x0 = (cx - LINE_SPAN).max(bounds.0);
        let x1 = (cx + LINE_SPAN).min(bounds.2 - 1);
        let mut hit = 0;
        let mut total = 0;
        let mut x = x0;
        while x <= x1 {
            total += 1;
            if diff(px(x, y), bg) >= EDGE_THRESH {
                hit += 1;
            }
            x += 3;
        }
        total > 0 && hit * 10 >= total * 8
    };
    let is_v_border = |x: i32, cy: i32| -> bool {
        let y0 = (cy - LINE_SPAN).max(bounds.1);
        let y1 = (cy + LINE_SPAN).min(bounds.3 - 1);
        let mut hit = 0;
        let mut total = 0;
        let mut y = y0;
        while y <= y1 {
            total += 1;
            if diff(px(x, y), bg) >= EDGE_THRESH {
                hit += 1;
            }
            y += 3;
        }
        total > 0 && hit * 10 >= total * 8
    };

    let mut top = None;
    for y in (bounds.1..cursor.1).rev() {
        if is_h_border(y, cursor.0) {
            top = Some(y + 1);
            break;
        }
    }
    let mut bottom = None;
    for y in (cursor.1 + 1)..bounds.3 {
        if is_h_border(y, cursor.0) {
            bottom = Some(y);
            break;
        }
    }
    let mut left = None;
    for x in (bounds.0..cursor.0).rev() {
        if is_v_border(x, cursor.1) {
            left = Some(x + 1);
            break;
        }
    }
    let mut right = None;
    for x in (cursor.0 + 1)..bounds.2 {
        if is_v_border(x, cursor.1) {
            right = Some(x);
            break;
        }
    }

    let (x0, y0, x1, y1) = (left?, top?, right?, bottom?);
    let (w, h) = (x1 - x0, y1 - y0);
    let win_area = rect_area(bounds);
    let card_area = rect_area((x0, y0, x1, y1));
    // 过滤过小噪点与几乎等于整窗的区域
    if w >= 48 && h >= 36 && card_area * 100 < win_area * 92 {
        Some((x0, y0, x1, y1))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uia_hit_stack_sorts_smallest_to_largest_and_deduplicates() {
        let win = (0, 0, 1000, 800);
        let rects = vec![
            (100, 100, 500, 400), // card
            (102, 101, 499, 398), // near-duplicate of card -> deduped
            (120, 120, 220, 160), // button inside card
            (0, 0, 600, 800),     // left pane
            (700, 100, 900, 300), // unrelated card
        ];
        let stack = build_hit_stack(&rects, win, (150, 140));
        assert_eq!(
            stack,
            vec![
                (120, 120, 220, 160),
                (100, 100, 500, 400),
                (0, 0, 600, 800),
                (0, 0, 1000, 800),
            ]
        );
    }

    #[test]
    fn uia_visual_card_fallback_detects_white_card_on_gray_bg() {
        let (w, h) = (300i32, 240i32);
        let stride = (w * 4) as usize;
        let mut bits = vec![0u8; stride * h as usize];
        // 灰色背景 (220, 220, 220)
        for px in bits.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[220, 220, 220, 255]);
        }
        // 中间一张纯白卡片 (40, 50, 220, 170)
        for y in 50..170 {
            for x in 40..220 {
                let i = y as usize * stride + x as usize * 4;
                bits[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let card = detect_visual_card(&bits, stride, w, h, (0, 0, w, h), (120, 110)).unwrap();
        assert_eq!(card, (40, 50, 220, 170));
    }
}
