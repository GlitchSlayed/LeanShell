//! Matching and DIP geometry.

use crate::config::WindowListMode;
#[cfg(test)]
use crate::indexer::AppEntry;
pub use leanshell_core::app_lookup::match_app;

pub const DEFAULT_APP_ICON_SIZE: f32 = 32.0;
pub const MIN_APP_ICON_SIZE: f32 = 24.0;
pub const MAX_APP_ICON_SIZE: f32 = 40.0;
pub const TILE_TOP: f32 = 5.0;
pub const TILE_BOTTOM: f32 = 51.0;
pub const TILE_RADIUS: f32 = 8.0;
pub const ICON_CENTER_Y: f32 = 26.0;
pub const INDICATOR_TOP: f32 = 46.0;

pub fn slide_value(from: f32, to: f32, progress: f32) -> f32 {
    from + (to - from) * crate::ease::smoothstep(progress)
}

/// The fastest pointer the edge hold follows, in physical pixels a second.
/// A faster step is a jump, not a glide: a pen or touch tap, Remote Desktop,
/// or an app moving the pointer.
const MAX_GLIDE_SPEED: f64 = 10_000.0;
/// An older sample is from before a pause, not from the same motion.
const MAX_SAMPLE_GAP: std::time::Duration = std::time::Duration::from_millis(250);
/// The fast poll's interval: samples closer together still allow this much travel.
const MIN_SAMPLE_GAP: std::time::Duration = std::time::Duration::from_millis(15);

/// Whether the pointer could have glided from `previous` to `current` in
/// `elapsed`, rather than jumped there.
pub fn glided(
    previous: windows::Win32::Foundation::POINT,
    current: windows::Win32::Foundation::POINT,
    elapsed: std::time::Duration,
) -> bool {
    if elapsed > MAX_SAMPLE_GAP {
        return false;
    }
    let distance = f64::from(current.x - previous.x).hypot(f64::from(current.y - previous.y));
    distance <= MAX_GLIDE_SPEED * elapsed.max(MIN_SAMPLE_GAP).as_secs_f64()
}

/// Hold one downward crossing of a shared monitor edge inside the dock's span.
/// All coordinates are physical pixels; right and bottom edges are exclusive.
/// This only decides geometry and never reads or changes the actual pointer.
pub fn bottom_edge_hold(
    monitors: &[windows::Win32::Foundation::RECT],
    previous: windows::Win32::Foundation::POINT,
    current: windows::Win32::Foundation::POINT,
    dock_span: std::ops::Range<i32>,
    already_held: bool,
) -> Option<windows::Win32::Foundation::POINT> {
    use windows::Win32::Foundation::POINT;
    if already_held || current.y <= previous.y || !dock_span.contains(&current.x) {
        return None;
    }
    let contains = |rect: &&windows::Win32::Foundation::RECT, point: POINT| {
        (rect.left..rect.right).contains(&point.x) && (rect.top..rect.bottom).contains(&point.y)
    };
    let upper = monitors.iter().find(|rect| contains(rect, previous))?;
    let lower = monitors.iter().find(|rect| contains(rect, current))?;
    if upper.bottom != lower.top || !(upper.left..upper.right).contains(&current.x) {
        return None;
    }
    // Interpolate the sampled motion: a diagonal must cross the shared edge
    // inside the dock too, rather than merely finish below its horizontal span.
    let fraction = (f64::from(upper.bottom) - f64::from(previous.y)) / (f64::from(current.y) - f64::from(previous.y));
    let crossing_x = f64::from(previous.x) + (f64::from(current.x) - f64::from(previous.x)) * fraction;
    let left = upper.left.max(lower.left).max(dock_span.start);
    let right = upper.right.min(lower.right).min(dock_span.end);
    (crossing_x >= f64::from(left) && crossing_x < f64::from(right)).then_some(POINT {
        x: current.x,
        y: upper.bottom - 1,
    })
}

/// Keep the consumed hold only in the two-pixel band on either side of the seam.
pub fn at_held_edge(
    monitor: windows::Win32::Foundation::RECT,
    cursor: windows::Win32::Foundation::POINT,
    dock_span: &std::ops::Range<i32>,
) -> bool {
    dock_span.contains(&cursor.x) && cursor.y >= monitor.bottom - 2 && cursor.y < monitor.bottom + 2
}

pub fn icon_pixels(dpi: u32, size: f32) -> i32 {
    (size * dpi as f32 / 96.0).round() as i32
}

pub const HEIGHT: f32 = 56.0;
pub const MARGIN: f32 = 9.0;
pub const SLOT: f32 = 48.0;
pub const PAD: f32 = 8.0;
pub const SEPARATOR: f32 = 9.0;

pub fn layout_scale(app_icon_size: f32) -> f32 {
    app_icon_size / DEFAULT_APP_ICON_SIZE
}

pub fn height(scale: f32) -> f32 {
    HEIGHT * scale
}
pub fn margin(scale: f32) -> f32 {
    MARGIN * scale
}
pub fn slot(scale: f32) -> f32 {
    SLOT * scale
}
pub fn pad(scale: f32) -> f32 {
    PAD * scale
}
pub fn separator_width(scale: f32) -> f32 {
    SEPARATOR * scale
}

pub fn width(running: usize) -> f32 {
    2.0 * PAD + (1 + running) as f32 * SLOT
}

pub fn width_scaled(running: usize, scale: f32) -> f32 {
    width(running) * scale
}

/// Main-axis coordinates in device-independent pixels. The end of a
/// vertical panel is the bottom, not the right edge of the monitor.
#[derive(Clone, Copy)]
pub struct PanelSpan {
    span: f32,
    pub parts_start: f32,
}

impl PanelSpan {
    pub fn new(span: f32, parts: &[Part], scale: f32) -> Self {
        let parts_start = span - (PANEL_END_PAD + status_width(parts) - SEPARATOR) * scale;
        Self { span, parts_start }
    }

    fn apps_end(self, scale: f32) -> f32 {
        self.parts_start - separator_width(scale)
    }
}

#[derive(Clone, Copy)]
pub struct SlotBudget {
    pub panel: bool,
    pub show_search: bool,
    pub has_divider: bool,
}

impl SlotBudget {
    /// Use the actual physical panel margins, then do all layout in DIPs.
    fn usable(self, mon_span: i32, dpi_scale: f32, scale: f32, parts: &[Part]) -> f32 {
        let span = if self.panel {
            let margins = 2.0 * (margin(scale) * dpi_scale).round();
            PanelSpan::new((mon_span as f32 - margins) / dpi_scale, parts, scale).apps_end(scale)
        } else {
            mon_span as f32 / dpi_scale - pad(scale) - status_width_scaled(parts, scale)
        };
        span - 2.0 * pad(scale)
    }

    /// Fit promoted icons only after reserving the search tile and at least
    /// one app slot. On exceptionally short panels even the search tile can
    /// collide with the fixed controls; leave it out until it fits again.
    pub fn fit(self, mon_span: i32, dpi_scale: f32, scale: f32, fixed: &[Part]) -> (Self, usize) {
        let free = self.usable(mon_span, dpi_scale, scale, fixed);
        let show_search = self.show_search && free >= slot(scale);
        let reserve = if show_search { 2.0 } else { 1.0 } * slot(scale);
        let limit = ((free - reserve).max(0.0) / (TRAY_W * scale)) as usize;
        (Self { show_search, ..self }, limit.min(MAX_INLINE))
    }

    /// The search tile takes a slot, but does not count toward app capacity.
    pub fn capacity(self, mon_span: i32, dpi_scale: f32, scale: f32, parts: &[Part]) -> usize {
        let available =
            self.usable(mon_span, dpi_scale, scale, parts) - if self.show_search { slot(scale) } else { 0.0 };
        // A lone app never has a pin divider. Do not lose its only slot.
        let gap = if self.has_divider && available >= 2.0 * slot(scale) {
            separator_width(scale)
        } else {
            0.0
        };
        ((available - gap) / slot(scale)).max(0.0) as usize
    }
}

pub fn left(index: usize) -> f32 {
    PAD + index as f32 * SLOT
}

#[cfg(test)]
pub fn left_scaled(index: usize, scale: f32) -> f32 {
    left(index) * scale
}

#[allow(dead_code)]
pub fn hit(x: f32, y: f32, running: usize) -> Option<usize> {
    if !(0.0..HEIGHT).contains(&y) {
        return None;
    }
    (0..1 + running).find(|&i| (left(i)..left(i) + SLOT).contains(&x))
}

#[allow(dead_code)]
pub fn hit_scaled(x: f32, y: f32, running: usize, scale: f32) -> Option<usize> {
    hit(x / scale, y / scale, running)
}

pub const PANEL_END_PAD: f32 = 14.0;

/// App slots and the optional rule between visible pinned and running apps.
#[derive(Clone, Copy)]
pub struct AppLayout {
    pub count: usize,
    pub pinned: usize,
    pub show_search: bool,
    pub panel: Option<PanelSpan>,
    pub center_apps: bool,
    pub vertical: bool,
}

impl AppLayout {
    pub fn divider(self) -> bool {
        self.pinned > 0 && self.pinned < self.count
    }
    pub fn gap(self) -> f32 {
        if self.divider() { SEPARATOR } else { 0.0 }
    }
    pub fn search_shift(self) -> f32 {
        if self.show_search { 0.0 } else { SLOT }
    }
    pub fn first_slot(self) -> usize {
        usize::from(!self.show_search)
    }
    pub fn offset_x(self, scale: f32) -> f32 {
        if self.center_apps
            && let Some(panel) = self.panel
        {
            let total = self.width(scale);
            // Center on the physical panel until doing so would cover status controls.
            let centered = (panel.span - total) / 2.0;
            centered.min(panel.apps_end(scale) - total).max(0.0)
        } else {
            0.0
        }
    }
    pub fn left(self, index: usize, scale: f32) -> f32 {
        self.offset_x(scale)
            + (left(index) - self.search_shift()
                + if self.divider() && index > self.pinned {
                    SEPARATOR
                } else {
                    0.0
                })
                * scale
    }
    pub fn width(self, scale: f32) -> f32 {
        width_scaled(self.count, scale) + (self.gap() - self.search_shift()) * scale
    }
    pub fn total_width(self, parts: &[Part], scale: f32) -> f32 {
        total_width_scaled(self.count, parts, scale) + (self.gap() - self.search_shift()) * scale
    }
    pub fn hit(self, x: f32, y: f32, scale: f32) -> Option<usize> {
        let (cross, main) = if self.vertical { (x, y) } else { (y, x) };
        if !(0.0..height(scale)).contains(&cross) {
            return None;
        }
        (self.first_slot()..=self.count)
            .find(|&i| (self.left(i, scale)..self.left(i, scale) + slot(scale)).contains(&main))
    }
    pub fn part_left(self, part: Part, parts: &[Part], scale: f32) -> Option<f32> {
        if let Some(panel) = self.panel {
            let index = parts.iter().position(|&p| p == part)?;
            let offset: f32 = parts[..index].iter().map(|p| p.width_scaled(scale)).sum();
            Some(panel.parts_start + offset)
        } else {
            part_left_scaled(part, self.count, parts, scale).map(|x| x + (self.gap() - self.search_shift()) * scale)
        }
    }
    pub fn part_hit(self, x: f32, y: f32, parts: &[Part], scale: f32) -> Option<Part> {
        let (cross, main) = if self.vertical { (x, y) } else { (y, x) };
        if let Some(panel) = self.panel {
            if main < panel.parts_start || main >= panel.span || !(0.0..height(scale)).contains(&cross) {
                return None;
            }
            let mut left = panel.parts_start;
            for &part in parts {
                let right = left + part.width_scaled(scale);
                if (left..right).contains(&main) {
                    return Some(part);
                }
                left = right;
            }
            None
        } else {
            part_hit_scaled(
                main - (self.gap() - self.search_shift()) * scale,
                cross,
                self.count,
                parts,
                scale,
            )
        }
    }
}

/// Pins keep their saved order; running apps keep their first-seen order.
pub fn pinned_first<T>(
    pins: impl IntoIterator<Item = T>,
    mut running: Vec<T>,
    same: impl Fn(&T, &T) -> bool,
) -> Vec<T> {
    let mut ordered = Vec::new();
    for pin in pins {
        if let Some(at) = running.iter().position(|item| same(&pin, item)) {
            ordered.push(running.remove(at));
        } else {
            ordered.push(pin);
        }
    }
    ordered.extend(running);
    ordered
}

pub const CHEVRON_W: f32 = 28.0;
pub const TRAY_W: f32 = 32.0;
pub const VOLUME_W: f32 = 46.0;
pub const BATTERY_W: f32 = 50.0;
pub const CLOCK_W: f32 = 88.0;
/// The window list above an app icon: its padding, one row per window, and
/// the widest a row may be before it is clipped, in DIPs.
pub const LIST_PAD: (f32, f32) = (7.0, 3.0);
pub const LIST_ROW: f32 = 22.0;
pub const LIST_TEXT_MAX: f32 = 280.0;

/// Whole rows that fit in a physical-pixel height, including both DIP paddings.
pub fn window_list_rows(available: i32, scale: f32, padding: f32) -> usize {
    let available = available.max(0) as f32;
    let rows = ((available / scale - 2.0 * padding).max(0.0) / LIST_ROW).floor() as usize;
    // Match the popup's rounding to whole physical pixels at fractional scales.
    if rows > 0 && ((rows as f32 * LIST_ROW + 2.0 * padding) * scale).ceil() > available {
        rows - 1
    } else {
        rows
    }
}

pub fn show_window_list(mode: WindowListMode, windows: usize) -> bool {
    windows > 0 && (mode == WindowListMode::Always || mode == WindowListMode::Multiple && windows > 1)
}
/// Notification-area icons shown in the dock; the rest are behind the chevron.
pub const MAX_INLINE: usize = 5;
/// Tray icons share the dock's enlarged visual rhythm.
pub const TRAY_ICON: f32 = 18.0;

/// The status parts after the apps, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// Opens the notification-area flyout.
    Chevron,
    /// The nth notification-area icon shown in the dock.
    Tray(usize),
    Volume,
    Battery,
    Clock,
}

impl Part {
    pub fn width(self) -> f32 {
        match self {
            Part::Chevron => CHEVRON_W,
            Part::Tray(_) => TRAY_W,
            Part::Volume => VOLUME_W,
            Part::Battery => BATTERY_W,
            Part::Clock => CLOCK_W,
        }
    }

    pub fn width_scaled(self, scale: f32) -> f32 {
        self.width() * scale
    }
}

/// At most a chevron, MAX_INLINE icons, volume, battery and the clock.
/// Hit testing and painting need the same order even while devices come and go.
#[derive(Debug)]
pub struct Parts {
    entries: [Part; MAX_INLINE + 4],
    len: usize,
}

impl std::ops::Deref for Parts {
    type Target = [Part];

    fn deref(&self) -> &[Part] {
        &self.entries[..self.len]
    }
}

/// A hosted but empty tray still gets a chevron; the clock is always last.
pub fn parts(tray: Option<usize>, volume: bool, battery: bool) -> Parts {
    let mut entries = [Part::Clock; MAX_INLINE + 4];
    let mut len = 0;
    if let Some(count) = tray {
        entries[len] = Part::Chevron;
        len += 1;
        for index in 0..count.min(MAX_INLINE) {
            entries[len] = Part::Tray(index);
            len += 1;
        }
    }
    if volume {
        entries[len] = Part::Volume;
        len += 1;
    }
    if battery {
        entries[len] = Part::Battery;
        len += 1;
    }
    Parts { entries, len: len + 1 }
}

/// The notification-area flyout: a grid of cells, as in Windows 11.
pub const FLYOUT_CELL: f32 = 40.0;
pub const FLYOUT_PAD: f32 = 8.0;
pub const FLYOUT_COLUMNS: usize = 5;
/// Space between the flyout and the dock.
pub const FLYOUT_GAP: f32 = 8.0;

/// The flyout's size in DIPs for `count` icons; an empty one keeps one cell.
pub fn flyout_size(count: usize) -> (f32, f32) {
    let columns = count.clamp(1, FLYOUT_COLUMNS);
    let rows = count.max(1).div_ceil(FLYOUT_COLUMNS);
    (
        2.0 * FLYOUT_PAD + columns as f32 * FLYOUT_CELL,
        2.0 * FLYOUT_PAD + rows as f32 * FLYOUT_CELL,
    )
}

/// The cell's top-left corner.
pub fn flyout_cell(index: usize) -> (f32, f32) {
    (
        FLYOUT_PAD + (index % FLYOUT_COLUMNS) as f32 * FLYOUT_CELL,
        FLYOUT_PAD + (index / FLYOUT_COLUMNS) as f32 * FLYOUT_CELL,
    )
}

pub fn flyout_hit(x: f32, y: f32, count: usize) -> Option<usize> {
    if x < FLYOUT_PAD || y < FLYOUT_PAD {
        return None;
    }
    let column = ((x - FLYOUT_PAD) / FLYOUT_CELL) as usize;
    let index = ((y - FLYOUT_PAD) / FLYOUT_CELL) as usize * FLYOUT_COLUMNS + column;
    (column < FLYOUT_COLUMNS && index < count).then_some(index)
}

/// The status parts follow the apps, after a separator.
pub fn status_width(parts: &[Part]) -> f32 {
    SEPARATOR + parts.iter().map(|part| part.width()).sum::<f32>()
}

pub fn status_width_scaled(parts: &[Part], scale: f32) -> f32 {
    status_width(parts) * scale
}

pub fn total_width(running: usize, parts: &[Part]) -> f32 {
    width(running) + status_width(parts)
}

pub fn total_width_scaled(running: usize, parts: &[Part], scale: f32) -> f32 {
    total_width(running, parts) * scale
}

/// Left edge of `part`, or `None` for a part the PC lacks.
pub fn part_left(part: Part, running: usize, parts: &[Part]) -> Option<f32> {
    let index = parts.iter().position(|&p| p == part)?;
    let start = width(running) - PAD + SEPARATOR;
    Some(start + parts[..index].iter().map(|part| part.width()).sum::<f32>())
}

pub fn part_left_scaled(part: Part, running: usize, parts: &[Part], scale: f32) -> Option<f32> {
    part_left(part, running, parts).map(|left| left * scale)
}

pub fn part_hit(x: f32, y: f32, running: usize, parts: &[Part]) -> Option<Part> {
    if !(0.0..HEIGHT).contains(&y) {
        return None;
    }
    parts
        .iter()
        .copied()
        .find(|&part| part_left(part, running, parts).is_some_and(|left| (left..left + part.width()).contains(&x)))
}

pub fn part_hit_scaled(x: f32, y: f32, running: usize, parts: &[Part], scale: f32) -> Option<Part> {
    part_hit(x / scale, y / scale, running, parts)
}

/// Wheel delta per volume percent, for 2% per 120-delta notch.
pub const WHEEL_PER_PERCENT: i32 = 60;

/// Spends whole percents of the accumulated wheel `delta` on `percent`, and
/// returns the new volume with the leftover delta, for precision touchpads.
pub fn wheel_volume(percent: u32, delta: i32) -> (u32, i32) {
    let steps = delta / WHEEL_PER_PERCENT;
    ((percent as i32 + steps).clamp(0, 100) as u32, delta % WHEEL_PER_PERCENT)
}

/// Wheel travel that switches one desktop: a mouse wheel's notch.
pub const DESKTOP_NOTCH: i32 = 120;

/// Adds wheel `delta` to the `travel` so far, negative toward the right.
/// Returns whether to switch right or left once a notch is complete, and the
/// travel left over. Turning the wheel back starts over.
pub fn wheel_desktop(travel: i32, delta: i32) -> (Option<bool>, i32) {
    let travel = if travel != 0 && (travel < 0) != (delta < 0) {
        delta
    } else {
        travel + delta
    };
    if travel.abs() >= DESKTOP_NOTCH {
        (Some(travel < 0), 0)
    } else {
        (None, travel)
    }
}

/// Keeps items in the order they first appeared. The window list arrives in
/// z-order, which changes whenever an app is focused; following it directly
/// made a clicked icon jump to another place in the dock.
pub fn stable_order<T>(previous: Vec<T>, current: Vec<T>, same: impl Fn(&T, &T) -> bool) -> Vec<T> {
    let mut current = current;
    let mut ordered = Vec::with_capacity(current.len());
    for old in previous {
        if let Some(at) = current.iter().position(|new| same(&old, new)) {
            ordered.push(current.remove(at));
        }
    }
    ordered.append(&mut current);
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    /// U12 regression: vertical panel capacity must be bounded by monitor HEIGHT, not width.
    ///
    /// A 1920×1080 landscape monitor should give many fewer slots on a vertical panel
    /// (bounded by 1080 height) than a horizontal panel (bounded by 1920 width).
    /// Before the fix both used 1920, so a vertical panel could list ~38 slots on a
    /// 1080-high monitor even though only ~21 would fit vertically.
    #[test]
    fn vertical_capacity_bounded_by_height_not_width() {
        let parts = parts(None, true, true);
        let budget = SlotBudget {
            panel: true,
            show_search: true,
            has_divider: false,
        };
        let horiz = budget.capacity(1920, 1.0, 1.0, &parts);
        let vert = budget.capacity(1080, 1.0, 1.0, &parts);

        // Horizontal spans more than vertical on a landscape monitor
        assert!(
            horiz > vert,
            "horizontal capacity {horiz} should exceed vertical {vert} on a 1920×1080 monitor"
        );
        assert_eq!(vert, 16);
    }

    #[test]
    fn centered_panel_keeps_status_clickable_at_capacity() {
        let parts = parts(Some(MAX_INLINE), true, true);
        for show_search in [false, true] {
            let budget = SlotBudget {
                panel: true,
                show_search,
                has_divider: true,
            };
            for scale in [0.75, 1.0, 1.25] {
                for dpi in [1.0, 1.25, 1.5, 1.75, 2.0] {
                    let n = budget.capacity(1440, dpi, scale, &parts);
                    let span = (1440.0 - 2.0 * (margin(scale) * dpi).round()) / dpi;
                    let panel = PanelSpan::new(span, &parts, scale);
                    for vertical in [true, false] {
                        let layout = AppLayout {
                            count: n,
                            pinned: 1.min(n),
                            show_search,
                            panel: Some(panel),
                            center_apps: true,
                            vertical,
                        };
                        for i in layout.first_slot()..=n {
                            let end = layout.left(i, scale) + slot(scale);
                            assert!(end <= panel.parts_start);
                            let main = end - slot(scale) / 2.0;
                            let (x, y) = if vertical { (10.0, main) } else { (main, 10.0) };
                            assert_eq!(layout.hit(x, y, scale), Some(i));
                            assert_eq!(layout.part_hit(x, y, &parts, scale), None);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn dock_budget_reserves_only_the_controls_that_fit() {
        let parts = parts(None, false, false);
        let budget = SlotBudget {
            panel: false,
            show_search: true,
            has_divider: true,
        };
        let one = (3.0 * PAD + status_width(&parts) + 2.0 * SLOT) as i32;
        assert_eq!(budget.capacity(one - 1, 1.0, 1.0, &parts), 0);
        assert_eq!(budget.capacity(one, 1.0, 1.0, &parts), 1);
        let no_search = SlotBudget {
            show_search: false,
            ..budget
        };
        assert_eq!(no_search.capacity(one + SEPARATOR as i32, 1.0, 1.0, &parts), 2);
        assert_eq!(no_search.capacity(0, 1.0, 1.0, &parts), 0);
    }

    #[test]
    fn compact_tray_frees_an_app_slot_and_restores_the_configured_search() {
        let budget = SlotBudget {
            panel: true,
            show_search: true,
            has_divider: true,
        };
        let fixed = parts(Some(0), true, true);
        for span in [720, 768, 900, 1080, 1440, 1920] {
            for dpi in [1.0, 1.25, 1.5, 1.75, 2.0] {
                for scale in [0.75, 1.0, 1.25] {
                    let (fit, limit) = budget.fit(span, dpi, scale, &fixed);
                    let actual = parts(Some(limit), true, true);
                    assert!(limit <= MAX_INLINE);
                    if fit.show_search {
                        assert!(fit.usable(span, dpi, scale, &actual) >= slot(scale));
                    }
                    if limit > 0 {
                        assert!(fit.capacity(span, dpi, scale, &actual) >= 1);
                    }
                }
            }
        }
        let (tiny, n) = budget.fit(720, 2.0, 1.25, &fixed);
        assert!(!tiny.show_search);
        assert_eq!(n, 0);
        let (wide, n) = budget.fit(1920, 1.0, 1.0, &fixed);
        assert!(wide.show_search);
        assert_eq!(n, MAX_INLINE);
    }

    #[test]
    fn pins_precede_running_apps_without_duplicates() {
        assert_eq!(
            pinned_first(["c", "a", "closed"], vec!["b", "a", "c", "d"], |a, b| a == b),
            ["c", "a", "closed", "b", "d"]
        );
        assert_eq!(pinned_first([], vec!["b", "a"], |a, b| a == b), ["b", "a"]);
    }

    #[test]
    fn pin_divider_geometry_and_hits_agree() {
        for scale in [0.75, 1.0, 1.25, 1.5, 2.0] {
            for (count, pinned) in [(0, 0), (3, 0), (3, 3), (3, 1), (3, 2)] {
                let layout = AppLayout {
                    count,
                    pinned,
                    show_search: true,
                    panel: None,
                    center_apps: false,
                    vertical: false,
                };
                assert_eq!(layout.divider(), pinned > 0 && pinned < count);
                let extra = if layout.divider() { SEPARATOR * scale } else { 0.0 };
                let parts = parts(Some(2), true, true);
                assert_eq!(
                    layout.total_width(&parts, scale),
                    total_width_scaled(count, &parts, scale) + extra
                );
                for i in 0..=count {
                    let x = layout.left(i, scale);
                    assert_eq!(layout.hit(x, 0.0, scale), Some(i));
                    assert_eq!(layout.hit(x + slot(scale) - 0.5, height(scale) - 0.5, scale), Some(i));
                    assert_eq!(layout.hit(x, height(scale), scale), None);
                }
                if layout.divider() {
                    let gap = left_scaled(pinned + 1, scale);
                    assert_eq!(layout.hit(gap, 10.0, scale), None);
                    assert_eq!(layout.hit(gap + extra - 0.1, 10.0, scale), None);
                }
                for part in parts.iter() {
                    let x = layout.part_left(*part, &parts, scale).unwrap();
                    assert_eq!(layout.part_hit(x + 1.0, 10.0, &parts, scale), Some(*part));
                }
                let clock = layout.part_left(Part::Clock, &parts, scale).unwrap();
                assert_eq!(clock + (CLOCK_W + PAD) * scale, layout.total_width(&parts, scale));

                let hidden_search = AppLayout {
                    show_search: false,
                    ..layout
                };
                if count > 0 {
                    assert_eq!(hidden_search.left(1, scale), pad(scale));
                    assert_eq!(hidden_search.hit(pad(scale) + 1.0, 10.0, scale), Some(1));
                }
                for part in parts.iter() {
                    let px = hidden_search.part_left(*part, &parts, scale).unwrap();
                    assert_eq!(hidden_search.part_hit(px + 1.0, 10.0, &parts, scale), Some(*part));
                }

                let panel_layout = AppLayout {
                    count,
                    pinned,
                    show_search: true,
                    panel: Some(PanelSpan::new(1920.0, &parts, scale)),
                    center_apps: false,
                    vertical: false,
                };
                for part in parts.iter() {
                    let px = panel_layout.part_left(*part, &parts, scale).unwrap();
                    assert_eq!(panel_layout.part_hit(px + 1.0, 10.0, &parts, scale), Some(*part));
                }
                let panel_clock = panel_layout.part_left(Part::Clock, &parts, scale).unwrap();
                assert_eq!(
                    panel_clock + Part::Clock.width_scaled(scale),
                    1920.0 - PANEL_END_PAD * scale
                );

                let centered_layout = AppLayout {
                    count,
                    pinned,
                    show_search: true,
                    panel: Some(PanelSpan::new(1920.0, &parts, scale)),
                    center_apps: true,
                    vertical: false,
                };
                let first_x = centered_layout.left(0, scale);
                let last_x = centered_layout.left(count, scale) + slot(scale);
                let app_center = (first_x + last_x) / 2.0;
                assert!((app_center - 1920.0 / 2.0).abs() < 1.0);
            }
        }
    }

    #[test]
    fn vertical_panel_geometry_and_hits_agree() {
        let parts = parts(Some(2), true, true);
        for scale in [1.0, 1.25, 1.5] {
            let v_layout = AppLayout {
                count: 3,
                pinned: 1,
                show_search: true,
                panel: Some(PanelSpan::new(1080.0, &parts, scale)),
                center_apps: false,
                vertical: true,
            };
            // Cross axis is X (0..height(scale)), main axis is Y
            for i in 0..=3 {
                let y = v_layout.left(i, scale);
                // Inside cross axis: hits slot i
                assert_eq!(v_layout.hit(10.0 * scale, y + 5.0, scale), Some(i));
                // Outside cross axis (X >= height): no hit
                assert_eq!(v_layout.hit(height(scale) + 1.0, y + 5.0, scale), None);
            }
            for part in parts.iter() {
                let py = v_layout.part_left(*part, &parts, scale).unwrap();
                assert_eq!(v_layout.part_hit(10.0 * scale, py + 1.0, &parts, scale), Some(*part));
                assert_eq!(v_layout.part_hit(height(scale) + 1.0, py + 1.0, &parts, scale), None);
            }
        }
    }

    #[test]
    fn window_list_fits_whole_rows_with_padding_at_each_scale() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            for padding in [0.0, LIST_PAD.1, 8.0] {
                assert_eq!(window_list_rows(-10, scale, padding), 0);
                assert_eq!(window_list_rows(0, scale, padding), 0);
                let padding_height = (2.0 * padding * scale).ceil() as i32;
                assert_eq!(window_list_rows(padding_height, scale, padding), 0);
                for rows in [1, 2, 10, 100] {
                    let height = ((rows as f32 * LIST_ROW + 2.0 * padding) * scale).ceil() as i32;
                    assert_eq!(window_list_rows(height, scale, padding), rows);
                    assert_eq!(window_list_rows(height - 1, scale, padding), rows - 1);
                    assert_eq!(window_list_rows(height + 1, scale, padding), rows);
                }
            }
        }
    }

    #[test]
    fn window_list_modes_follow_the_selected_policy() {
        assert!(show_window_list(WindowListMode::Always, 1));
        assert!(show_window_list(WindowListMode::Always, 3));
        assert!(!show_window_list(WindowListMode::Multiple, 1));
        assert!(show_window_list(WindowListMode::Multiple, 2));
        assert!(!show_window_list(WindowListMode::Off, 1));
        assert!(!show_window_list(WindowListMode::Off, 2));
        assert!(!show_window_list(WindowListMode::Always, 0));
    }

    #[test]
    fn app_icon_pixel_size_scales_with_dpi() {
        assert_eq!(icon_pixels(96, 24.0), 24);
        assert_eq!(icon_pixels(144, DEFAULT_APP_ICON_SIZE), 48);
        assert_eq!(icon_pixels(192, MAX_APP_ICON_SIZE), 80);
    }
    #[test]
    fn dock_geometry_scales_with_app_icon_size() {
        let small = layout_scale(MIN_APP_ICON_SIZE);
        let normal = layout_scale(DEFAULT_APP_ICON_SIZE);
        let large = layout_scale(MAX_APP_ICON_SIZE);
        assert_eq!((small, normal, large), (0.75, 1.0, 1.25));
        assert_eq!(height(small), 42.0);
        assert_eq!(slot(small), 36.0);
        assert_eq!(height(large), 70.0);
        assert_eq!(slot(large), 60.0);

        for scale in [small, normal, large] {
            let parts = parts(None, true, true);
            assert_eq!(total_width_scaled(2, &parts, scale), total_width(2, &parts) * scale);
            let x = left_scaled(1, scale) + slot(scale) / 2.0;
            assert_eq!(hit_scaled(x, height(scale) / 2.0, 2, scale), Some(1));
        }
    }

    #[test]
    fn scaled_slot_edges_match_hit_targets() {
        for size in [24.0, 28.0, 32.0, 36.0, 40.0] {
            let scale = layout_scale(size);
            for index in 0..=8 {
                let left = left_scaled(index, scale);
                let right = left + slot(scale);
                let bottom = height(scale);
                assert_eq!(left, (8.0 + index as f32 * 48.0) * size / 32.0);
                assert_eq!(right, left_scaled(index + 1, scale));
                assert_eq!(bottom, 56.0 * size / 32.0);
                assert_eq!(hit_scaled(left, 0.0, 8, scale), Some(index));
                assert_eq!(hit_scaled(right - 0.5, bottom - 0.5, 8, scale), Some(index));
                assert_eq!(hit_scaled(left, bottom, 8, scale), None);
                assert_ne!(hit_scaled(right, 0.0, 8, scale), Some(index));
            }
        }
    }

    #[test]
    fn slide_endpoints_and_reversal_are_continuous() {
        assert_eq!(slide_value(1.0, 0.0, 0.0), 1.0);
        assert_eq!(slide_value(1.0, 0.0, 1.0), 0.0);
        let midway = slide_value(0.0, 1.0, 0.4);
        assert_eq!(slide_value(midway, 0.0, 0.0), midway);
        assert!(slide_value(midway, 0.0, 0.1) < midway);
        assert_eq!(slide_value(0.0, 1.0, 2.0), 1.0);
    }
    #[test]
    fn stable_order_keeps_first_seen_positions() {
        let previous = vec!["a", "b", "c"];
        // Focusing c makes it first in z-order; it must stay third.
        let current = vec!["c", "a", "d", "b"];
        assert_eq!(stable_order(previous, current, |a, b| a == b), ["a", "b", "c", "d"]);
        // Closed apps drop out and leaving ones keep their relative order.
        assert_eq!(stable_order(vec!["a", "b"], vec!["b", "c"], |a, b| a == b), ["b", "c"]);
    }
    #[test]
    fn matches_full_paths_and_store_ids() {
        let apps = vec![
            AppEntry {
                id: "{folder}\\a.exe".into(),
                path: Some(r"C:\Apps\a.exe".into()),
                name: "A".into(),
                aliases: Vec::new(),
            },
            AppEntry {
                id: "Package!App".into(),
                path: None,
                name: "Store".into(),
                aliases: Vec::new(),
            },
        ];
        assert_eq!(match_app(&apps, r"\\?\C:\APPS\A.EXE", None).unwrap().name, "A");
        assert!(match_app(&apps, r"D:\Other\a.exe", None).is_none());
        assert_eq!(
            match_app(&apps, r"C:\Windows\ApplicationFrameHost.exe", Some("package!app"))
                .unwrap()
                .name,
            "Store"
        );
        assert!(match_app(&apps, "", None).is_none());
    }
    #[test]
    fn wheel_steps_volume_by_two_percent_within_range() {
        assert_eq!(wheel_volume(50, 120), (52, 0));
        assert_eq!(wheel_volume(50, -360), (44, 0));
        assert_eq!(wheel_volume(99, 120), (100, 0));
        assert_eq!(wheel_volume(1, -120), (0, 0));
        // Precision touchpads send fractions of a notch, which add up.
        assert_eq!(wheel_volume(50, 40), (50, 40));
        assert_eq!(wheel_volume(50, 40 + 40), (51, 20));
        assert_eq!(wheel_volume(50, -70), (49, -10));
    }
    #[test]
    fn wheel_switches_one_desktop_a_notch() {
        // Down and touchpad swipes right go to the desktop on the right.
        assert_eq!(wheel_desktop(0, -120), (Some(true), 0));
        assert_eq!(wheel_desktop(0, 120), (Some(false), 0));
        // A fast flick still switches only once.
        assert_eq!(wheel_desktop(0, -480), (Some(true), 0));
        // Precision touchpads send fractions of a notch, which add up.
        assert_eq!(wheel_desktop(0, -50), (None, -50));
        assert_eq!(wheel_desktop(-100, -50), (Some(true), 0));
        // Turning back starts over.
        assert_eq!(wheel_desktop(-100, 30), (None, 30));
    }
    #[test]
    fn floating_layout_and_hit_targets() {
        assert_eq!((HEIGHT, MARGIN, SLOT), (56.0, 9.0, 48.0));
        assert_eq!(width(2), 160.0);
        for count in [0, 1, 8, 30] {
            for index in 0..=count {
                assert_eq!(hit(left(index) + SLOT / 2.0, HEIGHT / 2.0, count), Some(index));
            }
            assert_eq!(hit(-1.0, 20.0, count), None);
            assert_eq!(hit(PAD, HEIGHT, count), None);
            let all = parts(None, true, true);
            let clock = part_left(Part::Clock, count, &all).unwrap();
            assert_eq!(clock + CLOCK_W + PAD, total_width(count, &all));
            let volume = part_left(Part::Volume, count, &all).unwrap();
            assert_eq!(part_hit(volume - 1.0, 20.0, count, &all), None);
            assert_eq!(part_hit(clock + 1.0, 20.0, count, &all), Some(Part::Clock));
            assert_eq!(part_hit(clock - 1.0, 20.0, count, &all), Some(Part::Battery));
            assert_eq!(part_hit(clock, HEIGHT, count, &all), None);
            assert_eq!(part_left(Part::Volume, count, &parts(None, false, false)), None);
        }
        for dpi in [96, 120, 144] {
            assert_eq!(
                icon_pixels(dpi, DEFAULT_APP_ICON_SIZE) as f32,
                DEFAULT_APP_ICON_SIZE * dpi as f32 / 96.0
            );
        }
        assert_eq!(((HEIGHT + MARGIN) * 120.0 / 96.0).round() as i32, 81);
    }
    #[test]
    fn status_order_matches_the_tray_and_available_devices() {
        for tray in [None, Some(0), Some(1), Some(MAX_INLINE), Some(usize::MAX)] {
            for volume in [false, true] {
                for battery in [false, true] {
                    let mut expected = Vec::new();
                    if let Some(n) = tray {
                        expected.push(Part::Chevron);
                        expected.extend((0..n.min(MAX_INLINE)).map(Part::Tray));
                    }
                    expected.extend(volume.then_some(Part::Volume));
                    expected.extend(battery.then_some(Part::Battery));
                    expected.push(Part::Clock);
                    assert_eq!(&parts(tray, volume, battery)[..], expected);
                }
            }
        }
    }

    #[test]
    fn tray_sits_between_apps_and_status() {
        let tray = parts(Some(2), true, true);
        assert_eq!(
            &tray[..],
            [
                Part::Chevron,
                Part::Tray(0),
                Part::Tray(1),
                Part::Volume,
                Part::Battery,
                Part::Clock
            ]
        );
        // The chevron starts right after the apps' separator.
        let chevron = part_left(Part::Chevron, 2, &tray).unwrap();
        assert_eq!(chevron, width(2) - PAD + SEPARATOR);
        assert_eq!(part_left(Part::Tray(0), 2, &tray), Some(chevron + CHEVRON_W));
        let volume = part_left(Part::Volume, 2, &tray).unwrap();
        assert_eq!(volume, chevron + CHEVRON_W + 2.0 * TRAY_W);
        assert_eq!(part_hit(chevron + 1.0, 20.0, 2, &tray), Some(Part::Chevron));
        assert_eq!(part_hit(volume - 1.0, 20.0, 2, &tray), Some(Part::Tray(1)));
        assert_eq!(
            total_width(2, &tray),
            total_width(2, &parts(None, true, true)) + CHEVRON_W + 2.0 * TRAY_W
        );
        // Inline icons are capped; with none, only the chevron shows.
        assert_eq!(parts(Some(9), false, false).len(), 1 + MAX_INLINE + 1);
        assert_eq!(&parts(Some(0), false, false)[..], [Part::Chevron, Part::Clock]);
        // Tray icons fit the dock's height budget.
        const { assert!(TRAY_ICON < HEIGHT && TRAY_ICON < TRAY_W) };
    }
    #[test]
    fn flyout_grid_wraps_at_five() {
        assert_eq!(flyout_size(0), flyout_size(1));
        assert_eq!(
            flyout_size(3),
            (2.0 * FLYOUT_PAD + 3.0 * FLYOUT_CELL, 2.0 * FLYOUT_PAD + FLYOUT_CELL)
        );
        assert_eq!(
            flyout_size(6),
            (
                2.0 * FLYOUT_PAD + 5.0 * FLYOUT_CELL,
                2.0 * FLYOUT_PAD + 2.0 * FLYOUT_CELL
            )
        );
        assert_eq!(flyout_cell(6), (FLYOUT_PAD + FLYOUT_CELL, FLYOUT_PAD + FLYOUT_CELL));
        let (x, y) = flyout_cell(6);
        assert_eq!(flyout_hit(x + 1.0, y + 1.0, 7), Some(6));
        assert_eq!(flyout_hit(x + 1.0, y + 1.0, 6), None);
        assert_eq!(flyout_hit(FLYOUT_PAD - 1.0, 10.0, 3), None);
        assert_eq!(flyout_hit(FLYOUT_PAD + 5.0 * FLYOUT_CELL + 1.0, 10.0, 9), None);
    }
}

#[cfg(test)]
mod edge_tests {
    use super::{at_held_edge, bottom_edge_hold, glided};
    use std::time::Duration;
    use windows::Win32::Foundation::{POINT, RECT};

    const UPPER: RECT = RECT {
        left: 0,
        top: 0,
        right: 2560,
        bottom: 1440,
    };
    const LOWER: RECT = RECT {
        left: 390,
        top: 1440,
        right: 2310,
        bottom: 2520,
    };

    fn point(x: i32, y: i32) -> POINT {
        POINT { x, y }
    }

    #[test]
    fn stacked_crossing_holds_at_last_physical_row_at_any_sample_speed() {
        for previous_y in [0, 1300, 1437, 1438, 1439] {
            for current_y in [1440, 1441, 1500, 2519] {
                assert_eq!(
                    bottom_edge_hold(
                        &[UPPER, LOWER],
                        point(1280, previous_y),
                        point(1280, current_y),
                        960..1600,
                        false
                    ),
                    Some(point(1280, 1439))
                );
            }
        }
    }

    #[test]
    fn jumps_and_samples_from_before_a_pause_are_not_glides() {
        let ms = Duration::from_millis;
        assert!(glided(point(1280, 1380), point(1280, 1500), ms(30)));
        assert!(glided(point(1280, 1420), point(1280, 1450), ms(15)));
        assert!(glided(point(1280, 1100), point(1280, 1500), ms(100)));
        assert!(glided(point(1280, 1400), point(1280, 1500), ms(5)));
        assert!(!glided(point(1280, 600), point(1280, 2280), ms(15)));
        assert!(!glided(point(1280, 600), point(1280, 2280), ms(100)));
        assert!(!glided(point(1280, 1300), point(1280, 2280), ms(30)));
        assert!(!glided(point(100, 1430), point(1280, 1450), ms(15)));
        assert!(!glided(point(1280, 1438), point(1280, 1442), ms(400)));
    }

    #[test]
    fn three_screens_hold_each_shared_edge_but_not_the_last() {
        let top = RECT {
            top: -1080,
            bottom: 0,
            ..UPPER
        };
        let monitors = [top, UPPER, LOWER];
        assert_eq!(
            bottom_edge_hold(&monitors, point(1280, -20), point(1280, 30), 960..1600, false),
            Some(point(1280, -1))
        );
        assert_eq!(
            bottom_edge_hold(&monitors, point(1280, 1400), point(1280, 1500), 960..1600, false),
            Some(point(1280, 1439))
        );
        assert_eq!(
            bottom_edge_hold(&monitors, point(1280, 2500), point(1280, 2520), 960..1600, false),
            None
        );
    }

    #[test]
    fn isolated_side_by_side_gaps_and_upward_motion_pass_freely() {
        let beside = RECT {
            left: 2560,
            right: 4480,
            top: 0,
            bottom: 1440,
        };
        let gap = RECT { top: 1441, ..LOWER };
        for monitors in [vec![UPPER], vec![UPPER, beside], vec![UPPER, gap]] {
            assert_eq!(
                bottom_edge_hold(&monitors, point(1280, 1400), point(1280, 1500), 960..1600, false),
                None
            );
        }
        assert_eq!(
            bottom_edge_hold(
                &[UPPER, beside],
                point(2550, 1430),
                point(2570, 1435),
                2400..2600,
                false
            ),
            None
        );
        assert_eq!(
            bottom_edge_hold(&[UPPER, LOWER], point(1280, 1500), point(1280, 1400), 960..1600, false),
            None
        );
    }

    #[test]
    fn dock_span_and_actual_shared_width_are_half_open() {
        for (x, expected) in [
            (959, None),
            (960, Some(point(960, 1439))),
            (1599, Some(point(1599, 1439))),
            (1600, None),
            (200, None),
            (2400, None),
        ] {
            assert_eq!(
                bottom_edge_hold(&[UPPER, LOWER], point(x, 1400), point(x, 1500), 960..1600, false),
                expected
            );
        }
        assert_eq!(
            bottom_edge_hold(&[UPPER, LOWER], point(0, 1439), point(1280, 1500), 960..1600, false),
            None
        );
        let offset = RECT {
            left: 2000,
            right: 3920,
            ..LOWER
        };
        assert_eq!(
            bottom_edge_hold(
                &[UPPER, offset],
                point(2200, 1400),
                point(2700, 1500),
                2000..2800,
                false
            ),
            None
        );
    }

    #[test]
    fn second_push_is_free_and_leaving_then_reapproaching_can_hold_again() {
        let monitors = [UPPER, LOWER];
        let held = bottom_edge_hold(&monitors, point(1280, 1400), point(1280, 1500), 960..1600, false).unwrap();
        assert_eq!(
            bottom_edge_hold(&monitors, held, point(1280, 1500), 960..1600, true),
            None
        );
        assert_eq!(
            bottom_edge_hold(&monitors, point(1280, 1400), point(1280, 1500), 960..1600, false),
            Some(held)
        );
    }

    #[test]
    fn consumed_hold_resets_after_leaving_either_side_or_the_dock_span() {
        for y in [1438, 1439, 1440, 1441] {
            assert!(at_held_edge(UPPER, point(1280, y), &(960..1600)));
        }
        for (x, y) in [(1280, 1437), (1280, 1442), (959, 1439), (1600, 1439)] {
            assert!(!at_held_edge(UPPER, point(x, y), &(960..1600)));
        }
    }

    #[test]
    fn mixed_dpi_uses_physical_span_without_rescaling_monitor_coordinates() {
        assert_eq!(
            bottom_edge_hold(&[UPPER, LOWER], point(1599, 1420), point(1599, 1460), 960..1600, false),
            Some(point(1599, 1439))
        );
        let upper_left = RECT {
            left: -2560,
            right: 0,
            top: -1440,
            bottom: 0,
        };
        let lower_left = RECT {
            left: -2170,
            right: -250,
            top: 0,
            bottom: 1080,
        };
        assert_eq!(
            bottom_edge_hold(
                &[upper_left, lower_left],
                point(-1280, -40),
                point(-1280, 40),
                -1600..-960,
                false
            ),
            Some(point(-1280, -1))
        );
    }
}
