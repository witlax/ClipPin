//! 选区纯几何：虚拟桌面物理像素、多屏负坐标、边界裁剪、拖动/缩放修饰键。
//!
//! 所有坐标都是物理像素；显示屏坐标与窗口本地坐标用 `screen_to_frame` 互转，
//! 混合 DPI 只影响 UI 控件尺寸，绝不缩放选区/截图像素。

#![allow(dead_code)]

pub type Point = (i32, i32);
/// 归一化矩形：x0 < x1 且 y0 < y1。
pub type Rect = (i32, i32, i32, i32);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub origin: Point,
    pub width: i32,
    pub height: i32,
    /// DPI scale (1.0 / 1.25 / 1.5 / 2.0); UI only, never applied to pixels.
    pub scale: f32,
}

impl Monitor {
    pub fn bounds(&self) -> Rect {
        (
            self.origin.0,
            self.origin.1,
            self.origin.0 + self.width,
            self.origin.1 + self.height,
        )
    }

    pub fn contains(&self, pt: Point) -> bool {
        let b = self.bounds();
        pt.0 >= b.0 && pt.0 < b.2 && pt.1 >= b.1 && pt.1 < b.3
    }
}

/// 所有显示器的外接矩形（物理像素，可为负坐标）。
pub fn virtual_bounds(monitors: &[Monitor]) -> Rect {
    if monitors.is_empty() {
        return (0, 0, 1, 1);
    }
    let mut out = monitors[0].bounds();
    for m in &monitors[1..] {
        let b = m.bounds();
        out = (
            out.0.min(b.0),
            out.1.min(b.1),
            out.2.max(b.2),
            out.3.max(b.3),
        );
    }
    out
}

/// 物理点落在哪块屏（混合缩放下用于 UI 缩放，不用于选区换算）。
pub fn monitor_at(monitors: &[Monitor], pt: Point) -> Option<&Monitor> {
    monitors.iter().find(|m| m.contains(pt))
}

pub fn screen_to_frame(pt: Point, origin: Point) -> Point {
    (pt.0 - origin.0, pt.1 - origin.1)
}

pub fn frame_to_screen(pt: Point, origin: Point) -> Point {
    (pt.0 + origin.0, pt.1 + origin.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
    Inside,
    None,
}

impl Handle {
    pub fn is_corner(self) -> bool {
        matches!(
            self,
            Handle::TopLeft | Handle::TopRight | Handle::BottomRight | Handle::BottomLeft
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragKind {
    /// 拖框新选（锚点固定）。
    NewBox { anchor: Point },
    /// 整体移动选区。
    Move { origin: Rect, press: Point },
    /// 拉角/拉边缩放。
    Resize {
        origin: Rect,
        handle: Handle,
        press: Point,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drag {
    pub kind: DragKind,
}

fn clamp_point(pt: Point, bounds: Rect) -> Point {
    (
        pt.0.clamp(bounds.0, (bounds.2 - 1).max(bounds.0)),
        pt.1.clamp(bounds.1, (bounds.3 - 1).max(bounds.1)),
    )
}

/// 两个点按边界裁剪后归一化；任何方向都不翻转，至少 1 像素。
pub fn normalize_box(a: Point, b: Point, bounds: Rect) -> Rect {
    let a = clamp_point(a, bounds);
    let b = clamp_point(b, bounds);
    let mut x0 = a.0.min(b.0);
    let mut x1 = a.0.max(b.0);
    let mut y0 = a.1.min(b.1);
    let mut y1 = a.1.max(b.1);
    if x1 <= x0 {
        x1 = (x0 + 1).min((bounds.2).max(bounds.0 + 1));
        if x1 <= x0 {
            x0 = (x1 - 1).max(bounds.0);
        }
    }
    if y1 <= y0 {
        y1 = (y0 + 1).min((bounds.3).max(bounds.1 + 1));
        if y1 <= y0 {
            y0 = (y1 - 1).max(bounds.1);
        }
    }
    (x0, y0, x1, y1)
}

/// Shift 正方形：锚点/对角固定，取较长边并按方向扩展。
fn square_from_corner(anchor: Point, target: Point, bounds: Rect) -> Rect {
    let dx = target.0 - anchor.0;
    let dy = target.1 - anchor.1;
    let side = dx.abs().max(dy.abs()).max(1);
    let sx = if dx < 0 { -1 } else { 1 };
    let sy = if dy < 0 { -1 } else { 1 };
    normalize_box(anchor, (anchor.0 + sx * side, anchor.1 + sy * side), bounds)
}

/// 鼠标落在选区的哪个手柄/内部。角优先于边，边优先于内部。
pub fn hit_handle(sel: Rect, pt: Point, tolerance: i32) -> Handle {
    let tol = tolerance.max(1);
    let near_left = (pt.0 - sel.0).abs() <= tol;
    let near_right = (pt.0 - sel.2).abs() <= tol;
    let near_top = (pt.1 - sel.1).abs() <= tol;
    let near_bottom = (pt.1 - sel.3).abs() <= tol;
    let within_x = pt.0 >= sel.0 - tol && pt.0 <= sel.2 + tol;
    let within_y = pt.1 >= sel.1 - tol && pt.1 <= sel.3 + tol;
    if !(within_x && within_y) {
        return Handle::None;
    }
    if near_left && near_top {
        return Handle::TopLeft;
    }
    if near_right && near_top {
        return Handle::TopRight;
    }
    if near_right && near_bottom {
        return Handle::BottomRight;
    }
    if near_left && near_bottom {
        return Handle::BottomLeft;
    }
    if near_top {
        return Handle::Top;
    }
    if near_bottom {
        return Handle::Bottom;
    }
    if near_left {
        return Handle::Left;
    }
    if near_right {
        return Handle::Right;
    }
    if pt.0 > sel.0 && pt.0 < sel.2 && pt.1 > sel.1 && pt.1 < sel.3 {
        Handle::Inside
    } else {
        Handle::None
    }
}

pub fn begin_selecting_drag(anchor: Point) -> Drag {
    Drag {
        kind: DragKind::NewBox { anchor },
    }
}

/// 标注阶段移动工具下：内部移动，边框/角缩放，外部不开始拖拽。
pub fn begin_move_drag(sel: Rect, pt: Point, tolerance: i32) -> Option<Drag> {
    match hit_handle(sel, pt, tolerance) {
        Handle::Inside => Some(Drag {
            kind: DragKind::Move {
                origin: sel,
                press: pt,
            },
        }),
        Handle::None => None,
        handle => Some(Drag {
            kind: DragKind::Resize {
                origin: sel,
                handle,
                press: pt,
            },
        }),
    }
}

/// 方向键微调：整体平移，保持大小并夹在边界内。
pub fn nudge_rect(rect: Rect, dx: i32, dy: i32, bounds: Rect) -> Rect {
    clamp_move(rect, dx, dy, bounds)
}

/// 方向键改边：`edge` 1=左 2=右 3=上 4=下，至少保留 1px 且不翻转。
pub fn resize_edge(rect: Rect, edge: u8, delta: (i32, i32), bounds: Rect) -> Rect {
    let (x0, y0, x1, y1) = rect;
    let mut r = rect;
    match edge {
        1 => r.0 = (x0 + delta.0).clamp(bounds.0, (x1 - 1).max(bounds.0)),
        2 => r.2 = (x1 + delta.0).clamp((x0 + 1).min(bounds.2), bounds.2),
        3 => r.1 = (y0 + delta.1).clamp(bounds.1, (y1 - 1).max(bounds.1)),
        4 => r.3 = (y1 + delta.1).clamp((y0 + 1).min(bounds.3), bounds.3),
        _ => {}
    }
    normalize_box((r.0, r.1), (r.2, r.3), bounds)
}

fn clamp_move(origin: Rect, dx: i32, dy: i32, bounds: Rect) -> Rect {
    let w = (origin.2 - origin.0).max(1);
    let h = (origin.3 - origin.1).max(1);
    let min_x = bounds.0;
    let max_x = (bounds.2 - w).max(min_x);
    let min_y = bounds.1;
    let max_y = (bounds.3 - h).max(min_y);
    let x0 = (origin.0 + dx).clamp(min_x, max_x);
    let y0 = (origin.1 + dy).clamp(min_y, max_y);
    (x0, y0, x0 + w, y0 + h)
}

/// 根据当前指针、边界、修饰键与空格暂移更新拖拽结果。
pub fn update_drag(
    drag: Drag,
    current: Point,
    bounds: Rect,
    mods: Modifiers,
    space_held: bool,
) -> Rect {
    match drag.kind {
        DragKind::NewBox { anchor } => {
            if mods.shift {
                square_from_corner(anchor, current, bounds)
            } else {
                normalize_box(anchor, current, bounds)
            }
        }
        DragKind::Move { origin, press } => {
            let mut dx = current.0 - press.0;
            let mut dy = current.1 - press.1;
            if mods.shift {
                if dx.abs() >= dy.abs() {
                    dy = 0;
                } else {
                    dx = 0;
                }
            }
            clamp_move(origin, dx, dy, bounds)
        }
        DragKind::Resize {
            origin,
            handle,
            press,
        } => {
            let dx = current.0 - press.0;
            let dy = current.1 - press.1;
            if space_held {
                // 按住空格把「调整大小」暂变成「平移」，拖拽状态保持不变，松手不跳变。
                return clamp_move(origin, dx, dy, bounds);
            }
            let (ox0, oy0, ox1, oy1) = origin;
            if mods.alt {
                return resize_from_center(origin, handle, dx, dy, mods.shift, bounds);
            }
            let mut x0 = ox0;
            let mut y0 = oy0;
            let mut x1 = ox1;
            let mut y1 = oy1;
            let mut dx_used = dx;
            let mut dy_used = dy;
            if mods.shift && handle.is_corner() {
                // 拉角 Shift：取位移较大的一轴，保持正方形（方向由手柄决定）。
                let sx = if matches!(handle, Handle::TopLeft | Handle::BottomLeft) {
                    -1
                } else {
                    1
                };
                let sy = if matches!(handle, Handle::TopLeft | Handle::TopRight) {
                    -1
                } else {
                    1
                };
                let side = dx.abs().max(dy.abs());
                dx_used = sx * side;
                dy_used = sy * side;
            }
            match handle {
                Handle::TopLeft => {
                    x0 = ox0 + dx_used;
                    y0 = oy0 + dy_used;
                }
                Handle::Top => {
                    y0 = oy0 + dy_used;
                }
                Handle::TopRight => {
                    x1 = ox1 + dx_used;
                    y0 = oy0 + dy_used;
                }
                Handle::Right => {
                    x1 = ox1 + dx_used;
                }
                Handle::BottomRight => {
                    x1 = ox1 + dx_used;
                    y1 = oy1 + dy_used;
                }
                Handle::Bottom => {
                    y1 = oy1 + dy_used;
                }
                Handle::BottomLeft => {
                    x0 = ox0 + dx_used;
                    y1 = oy1 + dy_used;
                }
                Handle::Left => {
                    x0 = ox0 + dx_used;
                }
                _ => {}
            }
            // 边界裁剪且不翻转：被拖动边不能越过对边（至少留 1px），对边固定。
            match handle {
                Handle::TopLeft | Handle::BottomLeft | Handle::Left => {
                    x0 = x0.clamp(bounds.0, (x1 - 1).max(bounds.0));
                }
                Handle::TopRight | Handle::BottomRight | Handle::Right => {
                    x1 = x1.clamp((x0 + 1).min(bounds.2), bounds.2);
                }
                _ => {}
            }
            match handle {
                Handle::TopLeft | Handle::TopRight | Handle::Top => {
                    y0 = y0.clamp(bounds.1, (y1 - 1).max(bounds.1));
                }
                Handle::BottomLeft | Handle::BottomRight | Handle::Bottom => {
                    y1 = y1.clamp((y0 + 1).min(bounds.3), bounds.3);
                }
                _ => {}
            }
            (x0, y0, x1, y1)
        }
    }
}

fn resize_from_center(
    origin: Rect,
    handle: Handle,
    dx: i32,
    dy: i32,
    square: bool,
    bounds: Rect,
) -> Rect {
    let cx2 = origin.0 + origin.2;
    let cy2 = origin.1 + origin.3;
    let mut hw = (origin.2 - origin.0 + 1) / 2;
    let mut hh = (origin.3 - origin.1 + 1) / 2;
    let sx = match handle {
        Handle::TopLeft | Handle::BottomLeft | Handle::Left => -1,
        Handle::TopRight | Handle::BottomRight | Handle::Right => 1,
        _ => 0,
    };
    let sy = match handle {
        Handle::TopLeft | Handle::TopRight | Handle::Top => -1,
        Handle::BottomLeft | Handle::BottomRight | Handle::Bottom => 1,
        _ => 0,
    };
    if sx != 0 {
        hw = (hw + sx * dx / 2).max(1);
    }
    if sy != 0 {
        hh = (hh + sy * dy / 2).max(1);
    }
    if square && sx != 0 && sy != 0 {
        let side = hw.max(hh);
        hw = side;
        hh = side;
    }
    // 夹在边界内且不翻转；以中心为准尽量保持对称。
    let max_hw = ((bounds.2 - bounds.0).max(2) / 2).max(1);
    let max_hh = ((bounds.3 - bounds.1).max(2) / 2).max(1);
    // 中心靠近边界时先按边界收缩半宽/半高，仍以原中心优先。
    let lo_x = bounds.0;
    let hi_x = bounds.2;
    let lo_y = bounds.1;
    let hi_y = bounds.3;
    let cx = (cx2 as f64 / 2.0).clamp(lo_x as f64, hi_x as f64);
    let cy = (cy2 as f64 / 2.0).clamp(lo_y as f64, hi_y as f64);
    let room_x = ((cx as i32 - lo_x).min(hi_x - cx as i32)).max(1);
    let room_y = ((cy as i32 - lo_y).min(hi_y - cy as i32)).max(1);
    let hw = hw.min(room_x).min(max_hw);
    let hh = hh.min(room_y).min(max_hh);
    let x0 = (cx as i32 - hw).max(lo_x);
    let x1 = (cx as i32 + hw).min(hi_x);
    let y0 = (cy as i32 - hh).max(lo_y);
    let y1 = (cy as i32 + hh).min(hi_y);
    normalize_box((x0, y0), (x1.max(x0 + 1), y1.max(y0 + 1)), bounds)
}

/// 窗口悬停/单击选窗：把窗口矩形夹进虚拟桌面并保证 1px。
pub fn select_window(win: Rect, bounds: Rect) -> Option<Rect> {
    let x0 = win.0.max(bounds.0).min(bounds.2);
    let x1 = win.2.min(bounds.2).max(bounds.0);
    let y0 = win.1.max(bounds.1).min(bounds.3);
    let y1 = win.3.min(bounds.3).max(bounds.1);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((x0, y0, x1, y1))
}

/// 双击序列：只允许一次提交，即使第一次抬起后阶段已变化。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DoubleClickTracker {
    last_down: Option<(u64, Point)>,
    pending_double: bool,
    committed: bool,
}

impl DoubleClickTracker {
    pub const INTERVAL_MS: u64 = 500;

    /// 按下：返回这是不是同一位置、间隔内的第二击。
    pub fn on_down(&mut self, now_ms: u64, pos: Point) -> bool {
        let is_double = matches!(
            self.last_down,
            Some((t, p)) if now_ms.saturating_sub(t) <= Self::INTERVAL_MS && p == pos
        );
        if is_double {
            self.pending_double = true;
        } else {
            self.pending_double = false;
            self.committed = false;
        }
        self.last_down = Some((now_ms, pos));
        is_double
    }

    /// 抬起：只有双击序列的第一次抬起返回 true（可提交一次）。
    pub fn on_up(&mut self) -> bool {
        if self.pending_double && !self.committed {
            self.committed = true;
            true
        } else {
            false
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    const LEFT_SCREEN: Monitor = Monitor {
        origin: (-1920, 0),
        width: 1920,
        height: 1080,
        scale: 1.0,
    };
    const MAIN_150: Monitor = Monitor {
        origin: (0, 0),
        width: 2880,
        height: 1620,
        scale: 1.5,
    };

    #[test]
    fn selection_normalize_reversed_and_clamped_on_left_screen() {
        let bounds = virtual_bounds(&[LEFT_SCREEN, MAIN_150]);
        let r = normalize_box((-1800, 900), (-1000, 200), bounds);
        assert_eq!(r, (-1800, 200, -1000, 900));
        assert!(r.0 <= r.2 && r.1 <= r.3);
        // 拖出虚拟桌面左边/上边：裁剪但不翻转
        let r = normalize_box((-2500, -100), (-1500, 400), bounds);
        assert_eq!(r, (-1920, 0, -1500, 400));
    }

    #[test]
    fn selection_collapsed_drag_keeps_at_least_one_pixel() {
        let bounds = (0, 0, 1920, 1080);
        assert_eq!(
            normalize_box((500, 500), (500, 500), bounds),
            (500, 500, 501, 501)
        );
        assert_eq!(
            normalize_box((1920, 1080), (5000, 5000), bounds),
            (1919, 1079, 1920, 1080)
        );
        assert_eq!(
            normalize_box((-50, -50), (-500, -500), bounds),
            (0, 0, 1, 1)
        );
    }

    #[test]
    fn selection_left_secondary_screen_frame_conversion_roundtrips() {
        let origin = (-1920, 0);
        let bounds = LEFT_SCREEN.bounds();
        let screen_pt = (-1700, 300);
        let local = screen_to_frame(screen_pt, origin);
        assert_eq!(local, (220, 300));
        assert_eq!(frame_to_screen(local, origin), screen_pt);
        // 鼠标本地坐标换算回屏幕坐标后做负坐标夹取不越界
        let r = normalize_box(local, (-100, 1200), bounds);
        assert!(r.0 >= bounds.0 && r.2 <= bounds.2);
        assert!(r.1 >= bounds.1 && r.3 <= bounds.3);
    }

    #[test]
    fn selection_mixed_scale_keeps_physical_pixels_unscaled() {
        let monitors = [LEFT_SCREEN, MAIN_150];
        let bounds = virtual_bounds(&monitors);
        assert_eq!(bounds, (-1920, 0, 2880, 1620));
        assert_eq!(monitor_at(&monitors, (-10, 10)).unwrap().scale, 1.0);
        assert_eq!(monitor_at(&monitors, (10, 10)).unwrap().scale, 1.5);
        // 150% 屏上的 300×200 物理选区在换算后大小不变
        let sel = normalize_box((100, 100), (400, 300), bounds);
        assert_eq!((sel.2 - sel.0, sel.3 - sel.1), (300, 200));
        // UI 控件才按 DPI 缩放；像素坐标不乘 scale
        let ui_hit = (32.0_f32 * 1.5).round() as i32;
        assert_eq!(ui_hit, 48);
        assert_eq!(sel.2 - sel.0, 300);
    }

    #[test]
    fn selection_move_shift_locks_to_dominant_axis() {
        let bounds = (0, 0, 1920, 1080);
        let origin = (100, 100, 300, 200);
        let drag = begin_move_drag(origin, (150, 150), 6).unwrap();
        let moved = update_drag(
            drag,
            (300, 170),
            bounds,
            Modifiers {
                shift: true,
                ..Default::default()
            },
            false,
        );
        assert_eq!(moved, (250, 100, 450, 200), "水平位移大 → 锁 y");
        let moved = update_drag(
            drag,
            (170, 320),
            bounds,
            Modifiers {
                shift: true,
                ..Default::default()
            },
            false,
        );
        assert_eq!(moved, (100, 270, 300, 370), "垂直位移大 → 锁 x");
    }

    #[test]
    fn selection_move_clamps_at_edges_without_resizing() {
        let bounds = (0, 0, 800, 600);
        let origin = (100, 100, 300, 200);
        let drag = begin_move_drag(origin, (150, 150), 6).unwrap();
        let moved = update_drag(drag, (-500, -500), bounds, Modifiers::default(), false);
        assert_eq!(moved, (0, 0, 200, 100));
        let moved = update_drag(drag, (5000, 5000), bounds, Modifiers::default(), false);
        assert_eq!(moved, (600, 500, 800, 600));
        assert_eq!((moved.2 - moved.0, moved.3 - moved.1), (200, 100));
    }

    #[test]
    fn selection_resize_corner_shift_makes_square() {
        let bounds = (0, 0, 1920, 1080);
        let origin = (100, 100, 200, 200);
        let drag = Drag {
            kind: DragKind::Resize {
                origin,
                handle: Handle::BottomRight,
                press: (200, 200),
            },
        };
        let r = update_drag(
            drag,
            (350, 230),
            bounds,
            Modifiers {
                shift: true,
                ..Default::default()
            },
            false,
        );
        assert_eq!(r, (100, 100, 350, 350), "左上固定，取长边成正方形");
        assert_eq!(r.2 - r.0, r.3 - r.1);
    }

    #[test]
    fn selection_resize_alt_keeps_center() {
        let bounds = (0, 0, 1920, 1080);
        let origin = (400, 400, 600, 500); // center (500, 450)
        let drag = Drag {
            kind: DragKind::Resize {
                origin,
                handle: Handle::BottomRight,
                press: (600, 500),
            },
        };
        let r = update_drag(
            drag,
            (640, 520),
            bounds,
            Modifiers {
                alt: true,
                ..Default::default()
            },
            false,
        );
        let old_cx = (origin.0 + origin.2) / 2;
        let old_cy = (origin.1 + origin.3) / 2;
        assert_eq!((r.0 + r.2) / 2, old_cx);
        assert_eq!((r.1 + r.3) / 2, old_cy);
        assert!(r.2 - r.0 > origin.2 - origin.0);
        assert!(r.3 - r.1 > origin.3 - origin.1);
    }

    #[test]
    fn selection_resize_past_opposite_edge_stops_at_one_pixel() {
        let bounds = (0, 0, 1000, 1000);
        let origin = (200, 200, 400, 400);
        let drag = Drag {
            kind: DragKind::Resize {
                origin,
                handle: Handle::TopLeft,
                press: (200, 200),
            },
        };
        let r = update_drag(drag, (900, 900), bounds, Modifiers::default(), false);
        assert_eq!(r, (399, 399, 400, 400), "不翻转，固定右下角，至少 1px");
        let drag_bottom_right = Drag {
            kind: DragKind::Resize {
                origin,
                handle: Handle::BottomRight,
                press: (400, 400),
            },
        };
        let r = update_drag(
            drag_bottom_right,
            (0, 0),
            bounds,
            Modifiers::default(),
            false,
        );
        assert_eq!(r, (200, 200, 201, 201));
    }

    #[test]
    fn selection_edge_handles_only_change_one_axis() {
        let bounds = (0, 0, 1920, 1080);
        let origin = (100, 100, 300, 200);
        let drag = Drag {
            kind: DragKind::Resize {
                origin,
                handle: Handle::Right,
                press: (300, 150),
            },
        };
        let r = update_drag(drag, (380, 250), bounds, Modifiers::default(), false);
        assert_eq!(r, (100, 100, 380, 200));
        let drag = Drag {
            kind: DragKind::Resize {
                origin,
                handle: Handle::Top,
                press: (200, 100),
            },
        };
        let r = update_drag(drag, (350, 60), bounds, Modifiers::default(), false);
        assert_eq!(r, (100, 60, 300, 200));
    }

    #[test]
    fn selection_space_pan_during_resize_does_not_jump_on_release() {
        let bounds = (0, 0, 1920, 1080);
        let origin = (100, 100, 300, 200);
        let drag = Drag {
            kind: DragKind::Resize {
                origin,
                handle: Handle::BottomRight,
                press: (300, 200),
            },
        };
        let current = (340, 240);
        let resized = update_drag(drag, current, bounds, Modifiers::default(), false);
        assert_eq!(resized, (100, 100, 340, 240));
        // 按住空格拖动：整体平移，尺寸不变
        let moved = update_drag(drag, current, bounds, Modifiers::default(), true);
        assert_eq!(moved, (140, 140, 340, 240));
        // 松开空格后回到按原点计算的缩放结果，不累积平移量、不跳变
        let resumed = update_drag(drag, current, bounds, Modifiers::default(), false);
        assert_eq!(resumed, resized);
    }

    #[test]
    fn selection_cross_screen_and_window_click_clamped() {
        let bounds = virtual_bounds(&[LEFT_SCREEN, MAIN_150]);
        // 跨左屏与主屏的选区合法
        let cross = normalize_box((-200, 100), (300, 500), bounds);
        assert_eq!(cross, (-200, 100, 300, 500));
        // 窗口点击选窗：部分越界的窗口夹进虚拟桌面
        assert_eq!(
            select_window((-2500, -50, -1000, 500), bounds),
            Some((-1920, 0, -1000, 500))
        );
        assert_eq!(select_window((5000, 5000, 6000, 6000), bounds), None);
    }

    #[test]
    fn selection_handle_hit_prioritizes_corners_and_edges() {
        let sel = (100, 100, 300, 200);
        assert_eq!(hit_handle(sel, (100, 100), 6), Handle::TopLeft);
        assert_eq!(hit_handle(sel, (300, 200), 6), Handle::BottomRight);
        assert_eq!(hit_handle(sel, (200, 103), 6), Handle::Top);
        assert_eq!(hit_handle(sel, (297, 150), 6), Handle::Right);
        assert_eq!(hit_handle(sel, (200, 150), 6), Handle::Inside);
        assert_eq!(hit_handle(sel, (500, 500), 6), Handle::None);
        // 内部点击不会误判成缩放手柄
        let drag = begin_move_drag(sel, (200, 150), 6).unwrap();
        assert!(matches!(drag.kind, DragKind::Move { .. }));
        let drag = begin_move_drag(sel, (100, 100), 6).unwrap();
        assert!(matches!(
            drag.kind,
            DragKind::Resize {
                handle: Handle::TopLeft,
                ..
            }
        ));
        assert!(begin_move_drag(sel, (600, 600), 6).is_none());
    }

    #[test]
    fn selection_double_click_sequence_commits_only_once() {
        let mut tracker = DoubleClickTracker::default();
        // 第一次点击：普通
        assert!(!tracker.on_down(1000, (500, 500)));
        assert!(!tracker.on_up());
        // 第二次点击（间隔 200ms，同一位置）：真实双击序列；第一次抬起后阶段可已改变
        assert!(tracker.on_down(1200, (500, 500)));
        assert!(tracker.on_up(), "双击第一次抬起允许提交一次");
        // 紧接着的额外抬起/第三击都不能再次提交
        assert!(!tracker.on_up(), "重复抬起不再提交");
        assert!(tracker.on_down(1260, (500, 500)));
        assert!(!tracker.on_up(), "三击不能变成第二次复制");
        // 间隔过久或换位置重新开始
        assert!(!tracker.on_down(5000, (500, 500)));
        assert!(!tracker.on_up());
        assert!(!tracker.on_down(5100, (600, 600)));
        assert!(!tracker.on_up());
    }

    #[test]
    fn selection_new_box_shift_squares_and_clamps() {
        let bounds = (-1920, 0, 2880, 1620);
        let anchor = (1000, 100);
        let r = update_drag(
            begin_selecting_drag(anchor),
            (1250, 180),
            bounds,
            Modifiers {
                shift: true,
                ..Default::default()
            },
            false,
        );
        assert_eq!(r, (1000, 100, 1250, 350));
        assert_eq!(r.2 - r.0, r.3 - r.1);
    }
}
