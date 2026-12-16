//! Pure window management engine: snap zones, keyboard/mouse snap state
//! machine, Master-Stack dynamic tiling, and Direct2D switcher layout/hit-testing.

/// Integer screen or DIP bounding rectangle (exclusive right/bottom).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WmRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl WmRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn width(self) -> i32 {
        let w = self.right.saturating_sub(self.left);
        if w > 0 { w } else { 0 }
    }

    pub const fn height(self) -> i32 {
        let h = self.bottom.saturating_sub(self.top);
        if h > 0 { h } else { 0 }
    }

    pub const fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// Insets the rectangle on all sides without inverting edges.
    pub const fn inset(self, pad: i32) -> Self {
        let pad = if pad > 0 { pad } else { 0 };
        let x = if pad > self.width() / 2 { self.width() / 2 } else { pad };
        let y = if pad > self.height() / 2 {
            self.height() / 2
        } else {
            pad
        };
        self.inset_axes(x, y)
    }

    const fn inset_axes(self, x: i32, y: i32) -> Self {
        let left = self.left + x;
        let top = self.top + y;
        Self {
            left,
            top,
            right: if self.right > left { self.right - x } else { left },
            bottom: if self.bottom > top { self.bottom - y } else { top },
        }
    }
}

/// Reserve two outside margins and one gutter between adjacent slots. Keep
/// the requested spacing whenever every tile still has at least one pixel.
/// If it no longer fits, prioritize windows over gaps on that axis.
fn axis_gap(length: i32, slots: i32, requested: i32) -> i32 {
    let max = (length - slots).max(0) / slots.saturating_add(1);
    if requested <= max {
        requested.max(0)
    } else {
        max.min(length / slots / 4)
    }
}

/// Screen edge, quarter, or maximized snap zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapZone {
    LeftHalf,
    RightHalf,
    TopHalf,
    BottomHalf,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Maximize,
}

impl SnapZone {
    /// Computes the pixel rectangle inside `work` with `gap` spacing.
    pub fn rect(self, work: WmRect, gap: i32) -> WmRect {
        let gx = axis_gap(work.width(), 2, gap);
        let gy = axis_gap(work.height(), 2, gap);
        let inner = work.inset_axes(gx, gy);
        // A one-pixel axis cannot be divided; either side gets that pixel.
        let (left_r, right_l) = if inner.width() < 2 {
            (inner.right, inner.left)
        } else {
            let edge = inner.left + (inner.width() - gx) / 2;
            (edge, edge + gx)
        };
        let (top_b, bottom_t) = if inner.height() < 2 {
            (inner.bottom, inner.top)
        } else {
            let edge = inner.top + (inner.height() - gy) / 2;
            (edge, edge + gy)
        };

        match self {
            SnapZone::LeftHalf => WmRect::new(inner.left, inner.top, left_r, inner.bottom),
            SnapZone::RightHalf => WmRect::new(right_l, inner.top, inner.right, inner.bottom),
            SnapZone::TopHalf => WmRect::new(inner.left, inner.top, inner.right, top_b),
            SnapZone::BottomHalf => WmRect::new(inner.left, bottom_t, inner.right, inner.bottom),
            SnapZone::TopLeft => WmRect::new(inner.left, inner.top, left_r, top_b),
            SnapZone::TopRight => WmRect::new(right_l, inner.top, inner.right, top_b),
            SnapZone::BottomLeft => WmRect::new(inner.left, bottom_t, left_r, inner.bottom),
            SnapZone::BottomRight => WmRect::new(right_l, bottom_t, inner.right, inner.bottom),
            SnapZone::Maximize => inner,
        }
    }
}

/// Arrow direction for `Win+Arrow` keyboard snapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapDirection {
    Left,
    Right,
    Up,
    Down,
}

/// Resulting window operation for a keyboard snap transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapAction {
    Snap(SnapZone),
    Restore,
    Minimize,
}

/// Computes the next `Win+Arrow` snap transition from the window's current zone.
pub const fn next_keyboard_snap(current: Option<SnapZone>, is_maximized: bool, dir: SnapDirection) -> SnapAction {
    if is_maximized && !matches!(current, Some(z) if !matches!(z, SnapZone::Maximize)) {
        return match dir {
            SnapDirection::Left => SnapAction::Snap(SnapZone::LeftHalf),
            SnapDirection::Right => SnapAction::Snap(SnapZone::RightHalf),
            SnapDirection::Up => SnapAction::Snap(SnapZone::Maximize),
            SnapDirection::Down => SnapAction::Restore,
        };
    }
    match (current, dir) {
        (None, SnapDirection::Left) => SnapAction::Snap(SnapZone::LeftHalf),
        (None, SnapDirection::Right) => SnapAction::Snap(SnapZone::RightHalf),
        (None, SnapDirection::Up) => SnapAction::Snap(SnapZone::Maximize),
        (None, SnapDirection::Down) => SnapAction::Minimize,

        (Some(SnapZone::LeftHalf), SnapDirection::Left) => SnapAction::Snap(SnapZone::LeftHalf),
        (Some(SnapZone::LeftHalf), SnapDirection::Right) => SnapAction::Restore,
        (Some(SnapZone::LeftHalf), SnapDirection::Up) => SnapAction::Snap(SnapZone::TopLeft),
        (Some(SnapZone::LeftHalf), SnapDirection::Down) => SnapAction::Snap(SnapZone::BottomLeft),

        (Some(SnapZone::RightHalf), SnapDirection::Left) => SnapAction::Restore,
        (Some(SnapZone::RightHalf), SnapDirection::Right) => SnapAction::Snap(SnapZone::RightHalf),
        (Some(SnapZone::RightHalf), SnapDirection::Up) => SnapAction::Snap(SnapZone::TopRight),
        (Some(SnapZone::RightHalf), SnapDirection::Down) => SnapAction::Snap(SnapZone::BottomRight),

        (Some(SnapZone::TopHalf), SnapDirection::Left) => SnapAction::Snap(SnapZone::TopLeft),
        (Some(SnapZone::TopHalf), SnapDirection::Right) => SnapAction::Snap(SnapZone::TopRight),
        (Some(SnapZone::TopHalf), SnapDirection::Up) => SnapAction::Snap(SnapZone::Maximize),
        (Some(SnapZone::TopHalf), SnapDirection::Down) => SnapAction::Restore,

        (Some(SnapZone::BottomHalf), SnapDirection::Left) => SnapAction::Snap(SnapZone::BottomLeft),
        (Some(SnapZone::BottomHalf), SnapDirection::Right) => SnapAction::Snap(SnapZone::BottomRight),
        (Some(SnapZone::BottomHalf), SnapDirection::Up) => SnapAction::Restore,
        (Some(SnapZone::BottomHalf), SnapDirection::Down) => SnapAction::Minimize,

        (Some(SnapZone::TopLeft), SnapDirection::Left) => SnapAction::Snap(SnapZone::TopLeft),
        (Some(SnapZone::TopLeft), SnapDirection::Right) => SnapAction::Snap(SnapZone::TopHalf),
        (Some(SnapZone::TopLeft), SnapDirection::Up) => SnapAction::Snap(SnapZone::Maximize),
        (Some(SnapZone::TopLeft), SnapDirection::Down) => SnapAction::Snap(SnapZone::LeftHalf),

        (Some(SnapZone::TopRight), SnapDirection::Left) => SnapAction::Snap(SnapZone::TopHalf),
        (Some(SnapZone::TopRight), SnapDirection::Right) => SnapAction::Snap(SnapZone::TopRight),
        (Some(SnapZone::TopRight), SnapDirection::Up) => SnapAction::Snap(SnapZone::Maximize),
        (Some(SnapZone::TopRight), SnapDirection::Down) => SnapAction::Snap(SnapZone::RightHalf),

        (Some(SnapZone::BottomLeft), SnapDirection::Left) => SnapAction::Snap(SnapZone::BottomLeft),
        (Some(SnapZone::BottomLeft), SnapDirection::Right) => SnapAction::Snap(SnapZone::BottomHalf),
        (Some(SnapZone::BottomLeft), SnapDirection::Up) => SnapAction::Snap(SnapZone::LeftHalf),
        (Some(SnapZone::BottomLeft), SnapDirection::Down) => SnapAction::Minimize,

        (Some(SnapZone::BottomRight), SnapDirection::Left) => SnapAction::Snap(SnapZone::BottomHalf),
        (Some(SnapZone::BottomRight), SnapDirection::Right) => SnapAction::Snap(SnapZone::BottomRight),
        (Some(SnapZone::BottomRight), SnapDirection::Up) => SnapAction::Snap(SnapZone::RightHalf),
        (Some(SnapZone::BottomRight), SnapDirection::Down) => SnapAction::Minimize,

        (Some(SnapZone::Maximize), SnapDirection::Left) => SnapAction::Snap(SnapZone::LeftHalf),
        (Some(SnapZone::Maximize), SnapDirection::Right) => SnapAction::Snap(SnapZone::RightHalf),
        (Some(SnapZone::Maximize), SnapDirection::Up) => SnapAction::Snap(SnapZone::Maximize),
        (Some(SnapZone::Maximize), SnapDirection::Down) => SnapAction::Restore,
    }
}

/// Detects an Aero-style mouse drag snap zone at screen coordinates `(x, y)` on `monitor`.
///
/// Bottom-center is intentionally left free so dragging near the dock never triggers
/// an accidental snap.
pub fn detect_mouse_snap_zone(
    x: i32,
    y: i32,
    monitor: WmRect,
    edge_threshold: i32,
    corner_span: i32,
) -> Option<SnapZone> {
    if !monitor.contains(x, y) {
        return None;
    }
    let edge = edge_threshold.max(1);
    let corner = corner_span.max(edge);

    let near_left = x < monitor.left.saturating_add(edge);
    let near_right = x >= monitor.right.saturating_sub(edge);
    let near_top = y < monitor.top.saturating_add(edge);
    let near_bottom = y >= monitor.bottom.saturating_sub(edge);

    let in_top_corner = y < monitor.top.saturating_add(corner);
    let in_bottom_corner = y >= monitor.bottom.saturating_sub(corner);
    let in_left_corner = x < monitor.left.saturating_add(corner);
    let in_right_corner = x >= monitor.right.saturating_sub(corner);

    if (near_left && in_top_corner) || (near_top && in_left_corner) {
        return Some(SnapZone::TopLeft);
    }
    if (near_right && in_top_corner) || (near_top && in_right_corner) {
        return Some(SnapZone::TopRight);
    }
    if (near_left && in_bottom_corner) || (near_bottom && in_left_corner) {
        return Some(SnapZone::BottomLeft);
    }
    if (near_right && in_bottom_corner) || (near_bottom && in_right_corner) {
        return Some(SnapZone::BottomRight);
    }
    if near_left {
        return Some(SnapZone::LeftHalf);
    }
    if near_right {
        return Some(SnapZone::RightHalf);
    }
    if near_top {
        return Some(SnapZone::Maximize);
    }
    None
}

/// Coalesce lifecycle notifications without a timer. A posted message and a
/// drag-deferred update are mutually exclusive: at most one refresh is owed.
#[derive(Debug, Default, PartialEq, Eq)]
pub enum RetileQueue {
    #[default]
    Idle,
    Posted,
    Deferred,
}

impl RetileQueue {
    /// True asks the caller to post one message. If posting fails, dispatch
    /// synchronously so a failed post cannot block all subsequent refreshes.
    pub fn request(&mut self, dragging: bool) -> bool {
        if *self != Self::Idle {
            return false;
        }
        *self = if dragging { Self::Deferred } else { Self::Posted };
        !dragging
    }

    /// A drag may start after the message was posted but before delivery.
    pub fn dispatch(&mut self, dragging: bool) -> bool {
        *self = if dragging { Self::Deferred } else { Self::Idle };
        !dragging
    }

    /// Ask for one fresh request only when an update was held for this drag.
    pub fn resume(&mut self) -> bool {
        if *self == Self::Deferred {
            *self = Self::Idle;
            true
        } else {
            false
        }
    }
}

/// Retain surviving tile order, append arrivals in enumeration order, and
/// honor a drag only if the source and the original preview target survived.
/// Inputs are window identifiers, never numeric slot positions.
pub fn update_tile_order(order: &mut Vec<isize>, live: &[isize], drop_target: Option<(isize, isize)>) {
    if drop_target.is_none() && order.as_slice() == live {
        return;
    }
    // A target missing from the prior order was never part of this preview.
    let drop_target = drop_target.filter(|(_, to)| order.contains(to));
    let incoming = drop_target.is_some_and(|(from, _)| !order.contains(&from));
    // Small desktops favor contiguous scans without additional allocations.
    // A large snapshot benefits from one membership set rather than O(n²).
    if live.len() < 192 {
        order.retain(|hwnd| live.contains(hwnd));
        for &hwnd in live {
            if !order.contains(&hwnd) {
                order.push(hwnd);
            }
        }
    } else {
        let mut arrivals: std::collections::HashSet<_> = live.iter().copied().collect();
        order.retain(|hwnd| arrivals.remove(hwnd));
        order.extend(live.iter().copied().filter(|hwnd| arrivals.remove(hwnd)));
    }

    if let Some((from, to)) = drop_target
        && from != to
        && let Some(source) = order.iter().position(|&hwnd| hwnd == from)
        && let Some(target) = order.iter().position(|&hwnd| hwnd == to)
    {
        if incoming {
            order.remove(source);
            order.insert(target - usize::from(source < target), from);
        } else {
            order.swap(source, target);
        }
    }
}

/// A compact master/stack grid. The same integer model drives a full retile
/// and a point lookup, with no per-window storage or OS handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileLayout {
    inner: WmRect,
    master_right: i32,
    stack_left: i32,
    stack_count: i32,
    gap_y: i32,
    base_h: i32,
    extra: i32,
}

impl TileLayout {
    /// Decline a layout when even gapless one-pixel slots cannot fit.
    pub fn new(count: usize, work: WmRect, gap: i32, master_ratio: f32) -> Option<Self> {
        let stack_count = i32::try_from(count.checked_sub(1)?).ok()?;
        let cols = if stack_count > 0 { 2 } else { 1 };
        let rows = stack_count.max(1);
        if work.right.checked_sub(work.left)? < cols || work.bottom.checked_sub(work.top)? < rows {
            return None;
        }
        let gx = axis_gap(work.width(), cols, gap);
        let gap_y = axis_gap(work.height(), rows, gap);
        let inner = work.inset_axes(gx, gap_y);
        let master_right = if stack_count == 0 {
            inner.right
        } else {
            let ratio = if master_ratio.is_finite() {
                master_ratio.clamp(0.25, 0.75)
            } else {
                0.5
            };
            let usable_w = inner.width() - gx;
            let master_w = ((usable_w as f32) * ratio).round() as i32;
            inner.left + master_w.clamp(1, usable_w - 1)
        };
        let usable_h = inner.height() - gap_y * (rows - 1);
        Some(Self {
            inner,
            master_right,
            stack_left: if stack_count > 0 {
                master_right + gx
            } else {
                inner.right
            },
            stack_count,
            gap_y,
            base_h: usable_h / rows,
            extra: usable_h % rows,
        })
    }

    pub fn slot(&self, index: usize) -> Option<WmRect> {
        if index == 0 {
            return Some(WmRect::new(
                self.inner.left,
                self.inner.top,
                self.master_right,
                self.inner.bottom,
            ));
        }
        let row = i32::try_from(index - 1).ok()?;
        if row >= self.stack_count {
            return None;
        }
        // Leftover pixels belong to the first rows, not the last row.
        let top = self.inner.top + row * (self.base_h + self.gap_y) + row.min(self.extra);
        let bottom = top + self.base_h + i32::from(row < self.extra);
        Some(WmRect::new(self.stack_left, top, self.inner.right, bottom))
    }

    /// Locate a preview slot in constant time, including mixed-height rows.
    pub fn hit(&self, x: i32, y: i32) -> Option<(usize, WmRect)> {
        if !self.inner.contains(x, y) {
            return None;
        }
        let index = if x < self.master_right {
            0
        } else {
            if x < self.stack_left || self.stack_count == 0 {
                return None;
            }
            let offset = y - self.inner.top;
            let stride = self.base_h + self.gap_y;
            let tall_region = self.extra * stride + self.extra;
            let row = if offset < tall_region {
                offset / (stride + 1)
            } else {
                self.extra + (offset - tall_region) / stride
            };
            row as usize + 1
        };
        // Reject inter-row gutters as well as the outer margins.
        let rect = self.slot(index)?;
        rect.contains(x, y).then_some((index, rect))
    }
}

/// Enumerate slots in the current window order without creating a second list.
pub fn tile_rects(hwnds: &[isize], work: WmRect, gap: i32, master_ratio: f32) -> impl Iterator<Item = (isize, WmRect)> {
    let layout = TileLayout::new(hwnds.len(), work, gap, master_ratio);
    hwnds
        .iter()
        .enumerate()
        .filter_map(move |(index, &hwnd)| layout.as_ref()?.slot(index).map(|rect| (hwnd, rect)))
}

/// Compatibility helper for callers that need to retain a snapshot.
pub fn compute_tile_rects(hwnds: &[isize], work: WmRect, gap: i32, master_ratio: f32) -> Vec<(isize, WmRect)> {
    tile_rects(hwnds, work, gap, master_ratio).collect()
}

/// Returns the slot index under screen coordinate `(x, y)` in a tiled layout.
pub fn hit_tile_slot(slots: &[(isize, WmRect)], x: i32, y: i32) -> Option<usize> {
    slots.iter().position(|(_, r)| r.contains(x, y))
}

/// Infers an updated master split ratio after a mouse resize sets the master right edge.
pub fn infer_master_ratio(work: WmRect, gap: i32, new_master_right: i32) -> f32 {
    let gap = axis_gap(work.width(), 2, gap);
    let inner = work.inset_axes(gap, 0);
    let usable_w = (inner.width() - gap).max(1);
    (new_master_right.saturating_sub(inner.left) as f32 / usable_w as f32).clamp(0.25, 0.75)
}

/// Floating-point DIP rectangle used by the Direct2D `Alt+Tab` / `Win+Tab` switcher.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DipRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl DipRect {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// Interactive region hit in the Direct2D `Alt+Tab` / `Win+Tab` switcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitcherHit {
    Card(usize),
    CloseCard(usize),
    DesktopPill(usize),
    ToggleTiling,
    None,
}

/// Pure DIP geometry for the Direct2D `Alt+Tab` and `Win+Tab` Task View overlay.
#[derive(Debug, Clone)]
pub struct SwitcherLayout {
    pub width: f32,
    pub height: f32,
    /// Absolute identities of the first displayed window and desktop.
    pub first_window: usize,
    pub first_desktop: usize,
    /// Number of cards on a full page; unchanged on a partial final page.
    page_size: usize,
    pub cards: Vec<DipRect>,
    pub close_buttons: Vec<DipRect>,
    pub desktop_pills: Vec<DipRect>,
    pub tiling_button: Option<DipRect>,
}

/// Pixel placement and the logical coordinates used for both drawing and input.
#[derive(Debug, Clone)]
pub struct SwitcherFrame {
    pub bounds: WmRect,
    pub dpi: u32,
    pub layout: SwitcherLayout,
}

/// Keep the same window selected when another card to its left disappears.
pub fn selection_after_close(selected: usize, closed: usize, remaining: usize) -> usize {
    selected
        .saturating_sub(usize::from(closed < selected))
        .min(remaining.saturating_sub(1))
}

impl SwitcherLayout {
    pub const CARD_W: f32 = 212.0;
    pub const CARD_H: f32 = 88.0;
    pub const GAP: f32 = 12.0;
    pub const PAD: f32 = 18.0;
    pub const HEADER_H: f32 = 34.0;
    pub const CLOSE_SIZE: f32 = 20.0;
    pub const PILL_H: f32 = 26.0;

    /// Fit a stable page into the work area, including negative screen origins.
    /// Only an area smaller than one card needs to scale below the monitor DPI.
    pub fn for_monitor(
        work: WmRect,
        dpi: u32,
        window_count: usize,
        selected: usize,
        desktop_count: usize,
        current_desktop: usize,
        task_view: bool,
    ) -> Option<SwitcherFrame> {
        let min_width = Self::CARD_W + 2.0 * Self::PAD;
        let min_height = Self::CARD_H + 2.0 * Self::PAD + Self::header(task_view);
        let max_scale = (work.width() as f32 / min_width).min(work.height() as f32 / min_height);
        let dpi = dpi.min((max_scale * 96.0).floor() as u32);
        if dpi == 0 {
            return None;
        }
        let scale = dpi as f32 / 96.0;
        // Leave a small gutter where possible, but never drop the only card.
        let width = (work.width() as f32 / scale - 16.0).floor().max(min_width);
        let height = (work.height() as f32 / scale - 16.0).floor().max(min_height);
        let cols = ((width - min_width) / (Self::CARD_W + Self::GAP)).floor().min(4.0) as usize + 1;
        let rows = ((height - min_height) / (Self::CARD_H + Self::GAP)).floor() as usize + 1;
        let capacity = cols * rows;
        let selected = selected.min(window_count.saturating_sub(1));
        // Base the frame on a complete page to avoid jumping when the last
        // page is only partially occupied. Do not create hit targets for blanks.
        let mut layout = Self::grid(
            window_count.min(capacity),
            desktop_count,
            task_view,
            cols,
            width.min(460.0),
        );
        layout.first_window = (selected / capacity) * capacity;
        let remaining = window_count - layout.first_window;
        layout.cards.truncate(remaining);
        layout.close_buttons.truncate(remaining);
        layout.reveal_desktop(current_desktop, desktop_count);

        let w = ((layout.width * scale).ceil() as i32).min(work.width());
        let h = ((layout.height * scale).ceil() as i32).min(work.height());
        let x = work.left + (work.width() - w) / 2;
        let y = work.top + (work.height() - h) / 2;
        Some(SwitcherFrame {
            bounds: WmRect::new(x, y, x + w, y + h),
            dpi,
            layout,
        })
    }

    /// A small page marker lives entirely in the bottom padding. It is not
    /// an interactive control, and its width stays constant on the last page.
    pub fn page_indicator(&self, total: usize) -> Option<(DipRect, DipRect)> {
        if self.page_size == 0 || total <= self.page_size {
            return None;
        }
        let pages = total.div_ceil(self.page_size);
        let page = (self.first_window / self.page_size).min(pages - 1);
        let track_width = 120.0;
        let left = (self.width - track_width) * 0.5;
        let top = self.height - Self::PAD * 0.5 - 1.5;
        let track = DipRect::new(left, top, left + track_width, top + 3.0);
        let width = (track_width / pages as f32).max(8.0);
        let x = left + (track_width - width) * page as f32 / (pages - 1) as f32;
        Some((track, DipRect::new(x, top, x + width, top + 3.0)))
    }

    pub fn shows_window(&self, index: usize) -> bool {
        index >= self.first_window && index - self.first_window < self.cards.len()
    }

    pub fn reveal_desktop(&mut self, current: usize, count: usize) {
        let visible = self.desktop_pills.len();
        self.first_desktop = current.saturating_sub(visible / 2).min(count.saturating_sub(visible));
    }

    fn header(task_view: bool) -> f32 {
        if task_view { Self::HEADER_H + 10.0 } else { 0.0 }
    }

    /// Computes the unpaged DIP geometry for a known number of visible cards.
    pub fn compute(window_count: usize, desktop_count: usize, task_view: bool, max_cols: usize) -> Self {
        Self::grid(window_count, desktop_count, task_view, max_cols, 460.0)
    }

    fn grid(window_count: usize, desktop_count: usize, task_view: bool, max_cols: usize, task_width: f32) -> Self {
        let cols = max_cols.clamp(1, 5);
        let grid_cols = window_count.max(1).min(cols);
        let rows = if window_count == 0 {
            1
        } else {
            window_count.div_ceil(cols)
        };
        let min_width = if task_view {
            task_width
        } else {
            Self::CARD_W + 2.0 * Self::PAD
        };
        let grid_w =
            grid_cols as f32 * Self::CARD_W + (grid_cols.saturating_sub(1)) as f32 * Self::GAP + 2.0 * Self::PAD;
        let width = grid_w.max(min_width);
        let header_offset = Self::header(task_view);
        let height =
            2.0 * Self::PAD + header_offset + rows as f32 * Self::CARD_H + (rows.saturating_sub(1)) as f32 * Self::GAP;

        let mut desktop_pills = Vec::new();
        let mut tiling_button = None;
        if task_view {
            let mut x = Self::PAD;
            let pill_w = 88.0;
            let pill_gap = 8.0;
            let top = Self::PAD;
            for _ in 0..desktop_count.max(1) {
                if x + pill_w > width - Self::PAD - 124.0 {
                    break;
                }
                desktop_pills.push(DipRect::new(x, top, x + pill_w, top + Self::PILL_H));
                x += pill_w + pill_gap;
            }
            let btn_w = 112.0;
            tiling_button = Some(DipRect::new(
                width - Self::PAD - btn_w,
                top,
                width - Self::PAD,
                top + Self::PILL_H,
            ));
        }

        let start_x =
            (width - (grid_cols as f32 * Self::CARD_W + (grid_cols.saturating_sub(1)) as f32 * Self::GAP)) / 2.0;
        let start_y = Self::PAD + header_offset;

        let mut cards = Vec::with_capacity(window_count);
        let mut close_buttons = Vec::with_capacity(window_count);
        for i in 0..window_count {
            let r = i / cols;
            let c = i % cols;
            let left = start_x + c as f32 * (Self::CARD_W + Self::GAP);
            let top = start_y + r as f32 * (Self::CARD_H + Self::GAP);
            let card = DipRect::new(left, top, left + Self::CARD_W, top + Self::CARD_H);
            let close = DipRect::new(
                card.right - 6.0 - Self::CLOSE_SIZE,
                card.top + 6.0,
                card.right - 6.0,
                card.top + 6.0 + Self::CLOSE_SIZE,
            );
            cards.push(card);
            close_buttons.push(close);
        }

        Self {
            width,
            height,
            first_window: 0,
            first_desktop: 0,
            page_size: window_count,
            cards,
            close_buttons,
            desktop_pills,
            tiling_button,
        }
    }

    /// Hit-tests a DIP coordinate `(x, y)` against close buttons, cards, desktop pills, and tiling button.
    pub fn hit_test(&self, x: f32, y: f32) -> SwitcherHit {
        if let Some(btn) = self.tiling_button
            && btn.contains(x, y)
        {
            return SwitcherHit::ToggleTiling;
        }
        if let Some(idx) = self.desktop_pills.iter().position(|r| r.contains(x, y)) {
            return SwitcherHit::DesktopPill(self.first_desktop + idx);
        }
        if let Some(idx) = self.close_buttons.iter().position(|r| r.contains(x, y)) {
            return SwitcherHit::CloseCard(self.first_window + idx);
        }
        if let Some(idx) = self.cards.iter().position(|r| r.contains(x, y)) {
            return SwitcherHit::Card(self.first_window + idx);
        }
        SwitcherHit::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_zone_rects_respect_gaps_and_quarters() {
        let work = WmRect::new(0, 0, 1920, 1080);
        assert_eq!(SnapZone::LeftHalf.rect(work, 0), WmRect::new(0, 0, 960, 1080));
        assert_eq!(SnapZone::RightHalf.rect(work, 0), WmRect::new(960, 0, 1920, 1080));
        assert_eq!(SnapZone::TopLeft.rect(work, 0), WmRect::new(0, 0, 960, 540));
        assert_eq!(SnapZone::BottomRight.rect(work, 0), WmRect::new(960, 540, 1920, 1080));

        let left = SnapZone::LeftHalf.rect(work, 8);
        let right = SnapZone::RightHalf.rect(work, 8);
        assert_eq!(left.left, 8);
        assert_eq!(right.left - left.right, 8);
        assert_eq!(right.right, 1912);
        assert_eq!(left.top, 8);
        assert_eq!(left.bottom, 1072);
    }

    #[test]
    fn keyboard_snap_transitions_handle_quadrants_and_restore() {
        assert_eq!(
            next_keyboard_snap(None, false, SnapDirection::Left),
            SnapAction::Snap(SnapZone::LeftHalf)
        );
        assert_eq!(
            next_keyboard_snap(Some(SnapZone::LeftHalf), false, SnapDirection::Up),
            SnapAction::Snap(SnapZone::TopLeft)
        );
        assert_eq!(
            next_keyboard_snap(Some(SnapZone::LeftHalf), false, SnapDirection::Right),
            SnapAction::Restore
        );
        assert_eq!(next_keyboard_snap(None, true, SnapDirection::Down), SnapAction::Restore);
        assert_eq!(
            next_keyboard_snap(None, false, SnapDirection::Down),
            SnapAction::Minimize
        );
        assert_eq!(
            next_keyboard_snap(Some(SnapZone::TopRight), false, SnapDirection::Left),
            SnapAction::Snap(SnapZone::TopHalf)
        );
    }

    #[test]
    fn mouse_snap_detects_edges_and_corners_without_capturing_bottom_center() {
        let mon = WmRect::new(0, 0, 1920, 1080);
        assert_eq!(detect_mouse_snap_zone(5, 500, mon, 16, 96), Some(SnapZone::LeftHalf));
        assert_eq!(
            detect_mouse_snap_zone(1915, 500, mon, 16, 96),
            Some(SnapZone::RightHalf)
        );
        assert_eq!(detect_mouse_snap_zone(960, 5, mon, 16, 96), Some(SnapZone::Maximize));
        assert_eq!(detect_mouse_snap_zone(5, 5, mon, 16, 96), Some(SnapZone::TopLeft));
        assert_eq!(
            detect_mouse_snap_zone(1910, 1070, mon, 16, 96),
            Some(SnapZone::BottomRight)
        );
        // Bottom center stays free for the auto-hide dock.
        assert_eq!(detect_mouse_snap_zone(960, 1075, mon, 16, 96), None);
        assert_eq!(detect_mouse_snap_zone(500, 500, mon, 16, 96), None);
    }

    #[test]
    fn master_stack_tiling_and_mouse_hit_testing() {
        let work = WmRect::new(0, 0, 1000, 800);
        assert!(compute_tile_rects(&[], work, 8, 0.5).is_empty());

        let single = compute_tile_rects(&[101], work, 8, 0.5);
        assert_eq!(single, vec![(101, WmRect::new(8, 8, 992, 792))]);

        let three = compute_tile_rects(&[1, 2, 3], work, 10, 0.6);
        assert_eq!(three.len(), 3);
        let (_, m) = three[0];
        let (_, s1) = three[1];
        let (_, s2) = three[2];
        assert_eq!(m.left, 10);
        assert_eq!(s1.left - m.right, 10);
        assert_eq!(s2.top - s1.bottom, 10);
        assert_eq!(s2.bottom, 790);

        assert_eq!(hit_tile_slot(&three, m.left + 20, m.top + 20), Some(0));
        assert_eq!(hit_tile_slot(&three, s1.left + 20, s1.top + 20), Some(1));
        assert_eq!(hit_tile_slot(&three, s2.left + 20, s2.top + 20), Some(2));

        let ratio = infer_master_ratio(work, 10, m.right);
        assert!((ratio - 0.6).abs() < 0.01);
        assert_eq!(infer_master_ratio(work, 10, 50), 0.25);
        assert_eq!(infer_master_ratio(work, 10, 990), 0.75);
    }

    #[test]
    fn lifecycle_bursts_post_once_and_resume_after_drag_or_delivery_failure() {
        let mut queue = RetileQueue::default();
        assert_eq!((0..10_000).filter(|_| queue.request(false)).count(), 1);
        assert!(!queue.resume()); // the posted message is still owed
        assert!(!queue.dispatch(true)); // drag began in the meantime
        assert!(!queue.request(true));
        assert!(queue.resume());
        assert!(!queue.resume());
        assert!(queue.request(false));
        assert!(queue.dispatch(false)); // also the synchronous post-failure path
        assert_eq!(queue, RetileQueue::Idle);
        assert!(!queue.request(true));
        assert!(queue.resume());
        assert!(queue.request(false));
        assert!(queue.dispatch(false));
    }

    #[test]
    fn a_drag_follows_the_previewed_window_not_a_reused_slot() {
        let mut order = vec![1, 2, 3, 4];
        update_tile_order(&mut order, &[4, 3, 1, 5], Some((1, 3)));
        assert_eq!(order, [3, 1, 4, 5]);

        // A lost target must not swap the next occupant of the same slot.
        update_tile_order(&mut order, &[5, 1, 3, 6], Some((3, 4)));
        assert_eq!(order, [3, 1, 5, 6]);
        // A lost source must not displace the remaining target.
        update_tile_order(&mut order, &[6, 5, 3, 7], Some((1, 5)));
        assert_eq!(order, [3, 5, 6, 7]);
        // Cross-monitor arrivals insert before the intended surviving target.
        update_tile_order(&mut order, &[8, 7, 6, 5, 3], Some((8, 5)));
        assert_eq!(order, [3, 8, 5, 6, 7]);

        // An unpreviewed newcomer cannot become a swap target.
        update_tile_order(&mut order, &[7, 5, 3, 9], Some((3, 9)));
        assert_eq!(order, [3, 5, 7, 9]);
    }

    #[test]
    fn large_and_small_tile_orders_keep_stable_survivors_and_unique_arrivals() {
        for count in [1, 8, 128, 191, 192, 193, 1024] {
            let mut order: Vec<isize> = (0..count).collect();
            let mut live: Vec<_> = (count / 4..count + count / 4).rev().collect();
            let expected: Vec<_> = (count / 4..count).chain((count..count + count / 4).rev()).collect();
            live.extend_from_within(..1);
            update_tile_order(&mut order, &live, None);
            assert_eq!(order, expected);
            update_tile_order(&mut order, &live, None);
            assert_eq!(order, expected);
            update_tile_order(&mut order, &[], None);
            assert!(order.is_empty());
        }
    }

    #[test]
    fn dense_stacks_reduce_only_unusable_spacing_and_keep_the_original_order() {
        let work = WmRect::new(-1366, -200, 0, 528);
        let handles: Vec<_> = (0..100).collect();
        for count in [1, 2, 3, 32, 60, 100] {
            let tiles = compute_tile_rects(&handles[..count], work, 12, 0.55);
            let layout = TileLayout::new(count, work, 12, 0.55).unwrap();
            assert_eq!(tiles.len(), count);
            assert!(layout.slot(count).is_none());
            for (index, &(hwnd, tile)) in tiles.iter().enumerate() {
                assert_eq!(hwnd, handles[index]);
                assert!(tile.width() > 0 && tile.height() > 0);
                assert!(work.contains(tile.left, tile.top));
                assert!(work.contains(tile.right - 1, tile.bottom - 1));
                assert_eq!(layout.hit(tile.left, tile.top), Some((index, tile)));
                assert_eq!(layout.hit(tile.right - 1, tile.bottom - 1), Some((index, tile)));
                if index > 0 {
                    assert_eq!(tile.left - tiles[0].1.right, 12);
                }
                if index > 1 {
                    assert!(tile.top >= tiles[index - 1].1.bottom);
                    if count <= 32 {
                        assert_eq!(tile.top - tiles[index - 1].1.bottom, 12);
                    }
                }
            }
        }
    }

    #[test]
    fn direct_tile_hits_match_every_rect_and_gutter_on_uneven_grids() {
        let work = WmRect::new(-19, -7, 18, 46);
        let ids: Vec<_> = (0..15).collect();
        for count in [1, 2, 3, 4, 7, 15] {
            for gap in [-1, 0, 1, 3, 5, 12, i32::MAX] {
                for ratio in [0.25, 0.55, 0.75, f32::NAN] {
                    let slots = compute_tile_rects(&ids[..count], work, gap, ratio);
                    let layout = TileLayout::new(count, work, gap, ratio).unwrap();
                    for y in work.top - 1..=work.bottom {
                        for x in work.left - 1..=work.right {
                            let expected = hit_tile_slot(&slots, x, y).map(|i| (i, slots[i].1));
                            assert_eq!(layout.hit(x, y), expected, "count={count} gap={gap} point={x},{y}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn zero_impossible_and_extreme_work_areas_do_not_create_bad_targets() {
        assert!(TileLayout::new(0, WmRect::new(0, 0, 4, 4), 0, 0.5).is_none());
        assert!(TileLayout::new(1, WmRect::default(), 0, 0.5).is_none());
        assert!(TileLayout::new(2, WmRect::new(0, 0, 1, 4), 0, 0.5).is_none());
        assert!(TileLayout::new(6, WmRect::new(0, 0, 4, 4), 8, 0.5).is_none());
        let invalid = WmRect::new(i32::MIN, 0, i32::MAX, 1);
        assert!(TileLayout::new(2, invalid, 0, 0.5).is_none());
        let large = TileLayout::new(2, WmRect::new(0, 0, 2, i32::MAX), 0, 0.5).unwrap();
        assert_eq!(large.hit(1, i32::MAX - 1).unwrap().0, 1);
        for work in [
            WmRect::new(-1, -1, 0, 0),
            WmRect::new(0, 0, 2, 3),
            WmRect::new(i32::MIN, i32::MIN, i32::MIN + 33, i32::MIN + 50),
            WmRect::new(i32::MAX - 54, i32::MAX - 27, i32::MAX, i32::MAX),
        ] {
            for gap in [-10, 0, 8, 32, i32::MAX] {
                let inset = work.inset(gap);
                assert!(inset.left <= inset.right && inset.top <= inset.bottom);
                assert!(inset.right <= work.right && inset.bottom <= work.bottom);
                for zone in [
                    SnapZone::LeftHalf,
                    SnapZone::RightHalf,
                    SnapZone::TopHalf,
                    SnapZone::BottomHalf,
                    SnapZone::TopLeft,
                    SnapZone::TopRight,
                    SnapZone::BottomLeft,
                    SnapZone::BottomRight,
                    SnapZone::Maximize,
                ] {
                    let rect = zone.rect(work, gap);
                    assert!(rect.width() >= 1 && rect.height() >= 1);
                    assert!(work.contains(rect.left, rect.top));
                    assert!(work.contains(rect.right - 1, rect.bottom - 1));
                }
                let _ = detect_mouse_snap_zone(work.left, work.top, work, gap, gap);
            }
        }
    }

    #[test]
    fn monitor_pages_keep_selection_and_controls_inside_negative_origin_work_areas() {
        for (width, height) in [(160, 110), (640, 360), (1366, 728), (3840, 2100)] {
            let work = WmRect::new(-width - 10, -100, -10, height - 100);
            for dpi in [96, 120, 144, 192, 240] {
                for task_view in [false, true] {
                    for count in [0usize, 1, 5, 35, 100, 1_000] {
                        for selected in [0, count / 2, count.saturating_sub(1)] {
                            let frame =
                                SwitcherLayout::for_monitor(work, dpi, count, selected, 20, 19, task_view).unwrap();
                            assert!(frame.bounds.left >= work.left && frame.bounds.top >= work.top);
                            assert!(frame.bounds.right <= work.right && frame.bounds.bottom <= work.bottom);
                            assert!(frame.dpi > 0 && frame.dpi <= dpi);
                            let layout = frame.layout;
                            assert_eq!(layout.shows_window(selected), count != 0);
                            assert_eq!(layout.cards.len(), layout.close_buttons.len());
                            assert!(layout.first_window + layout.cards.len() <= count);
                            for (slot, card) in layout.cards.iter().enumerate() {
                                assert!(card.left >= 0.0 && card.right <= layout.width);
                                assert!(card.top >= 0.0 && card.bottom <= layout.height);
                                let index = layout.first_window + slot;
                                assert_eq!(
                                    layout.hit_test(card.left + 5.0, card.top + 5.0),
                                    SwitcherHit::Card(index)
                                );
                                let close = layout.close_buttons[slot];
                                assert_eq!(layout.hit_test(close.left, close.top), SwitcherHit::CloseCard(index));
                            }
                            if task_view {
                                let last = layout.desktop_pills.last().unwrap();
                                assert_eq!(layout.hit_test(last.left, last.top), SwitcherHit::DesktopPill(19));
                                assert!(last.right < layout.tiling_button.unwrap().left);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn final_page_has_a_stable_size_and_no_phantom_hits() {
        let work = WmRect::new(0, 0, 1366, 728);
        let first = SwitcherLayout::for_monitor(work, 144, 100, 0, 20, 0, true).unwrap();
        let last = SwitcherLayout::for_monitor(work, 144, 100, 99, 20, 19, true).unwrap();
        assert_eq!(first.bounds, last.bounds);
        assert_eq!(last.layout.first_window, 96);
        assert_eq!(last.layout.cards.len(), 4);
        let (track, first_marker) = first.layout.page_indicator(100).unwrap();
        let (last_track, last_marker) = last.layout.page_indicator(100).unwrap();
        assert_eq!(track, last_track);
        assert_eq!(track.left, first_marker.left);
        assert!((track.right - last_marker.right).abs() < 0.001);
        assert!(track.top > first.layout.cards.last().unwrap().bottom);
        assert!(track.bottom < first.layout.height);
        assert_eq!(first.layout.hit_test(track.left, track.top), SwitcherHit::None);
        assert!(first.layout.page_indicator(12).is_none());
        let empty = first.layout.cards[4];
        assert_eq!(last.layout.hit_test(empty.left, empty.top), SwitcherHit::None);
        assert!(SwitcherLayout::for_monitor(WmRect::default(), 96, 3, 0, 1, 0, false).is_none());
        assert!(SwitcherLayout::for_monitor(work, 0, 3, 0, 1, 0, false).is_none());
    }

    #[test]
    fn closing_a_card_preserves_an_unrelated_selection() {
        assert_eq!(selection_after_close(5, 1, 8), 4);
        assert_eq!(selection_after_close(5, 7, 8), 5);
        assert_eq!(selection_after_close(5, 5, 8), 5);
        assert_eq!(selection_after_close(8, 8, 8), 7);
        assert_eq!(selection_after_close(0, 0, 0), 0);
    }

    #[test]
    fn switcher_layout_supports_mouse_close_card_and_task_view_controls() {
        let layout = SwitcherLayout::compute(4, 3, true, 4);
        assert_eq!(layout.cards.len(), 4);
        assert_eq!(layout.desktop_pills.len(), 3);
        assert!(layout.tiling_button.is_some());

        let btn = layout.tiling_button.unwrap();
        assert_eq!(
            layout.hit_test(btn.left + 4.0, btn.top + 4.0),
            SwitcherHit::ToggleTiling
        );
        let pill = layout.desktop_pills[1];
        assert_eq!(
            layout.hit_test(pill.left + 4.0, pill.top + 4.0),
            SwitcherHit::DesktopPill(1)
        );
        let close = layout.close_buttons[2];
        assert_eq!(
            layout.hit_test(close.left + 2.0, close.top + 2.0),
            SwitcherHit::CloseCard(2)
        );
        let card = layout.cards[2];
        assert_eq!(layout.hit_test(card.left + 8.0, card.top + 20.0), SwitcherHit::Card(2));
        assert_eq!(layout.hit_test(1.0, 1.0), SwitcherHit::None);
    }
}
