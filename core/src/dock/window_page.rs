//! Keep the initial window order stable while the foreground changes. Only
//! visible rows own labels; the navigation row never owns a window handle.

use super::{LIST_PAD, LIST_ROW, LIST_TEXT_MAX, window_list_rows};
use crate::{PanelEdge, WmRect};
use std::fmt::Write;

const TEXT_PAD: f32 = 8.0;

/// Keep the text off the hover highlight edges. Very narrow work areas
/// give up the gutter before it can consume more than half a row.
pub fn text_inset(row_width: f32) -> f32 {
    (row_width * 0.25).clamp(0.0, TEXT_PAD)
}

/// Physical work area on the usable side of the hovered dock item. Reserve
/// the same margin at screen edges as between the icon and the list.
#[derive(Clone, Copy, Debug)]
pub struct WindowBounds {
    area: WmRect,
    anchor: WmRect,
    edge: PanelEdge,
    scale: f32,
}

impl WindowBounds {
    pub fn new(work: WmRect, anchor: WmRect, edge: PanelEdge, scale: f32) -> Self {
        let gap = (6.0 * scale).round() as i32;
        let mut area = work.inset(gap);
        match edge {
            PanelEdge::Top => area.top = area.top.max(anchor.bottom.saturating_add(gap)),
            PanelEdge::Bottom => area.bottom = area.bottom.min(anchor.top.saturating_sub(gap)),
            PanelEdge::Left => area.left = area.left.max(anchor.right.saturating_add(gap)),
            PanelEdge::Right => area.right = area.right.min(anchor.left.saturating_sub(gap)),
        }
        Self {
            area,
            anchor,
            edge,
            scale,
        }
    }

    pub fn capacity(&self) -> usize {
        if !self.scale.is_finite() || self.scale <= 0.0 || self.area.width() as f32 <= 2.0 * LIST_PAD.0 * self.scale {
            return 0;
        }
        window_list_rows(self.area.height(), self.scale, LIST_PAD.1)
    }

    /// The renderer clips titles at the inner row. A page turn always
    /// retains the same outer bounds even when the next titles are shorter.
    pub fn place(&self, page: &WindowPage, text_width: f32) -> Option<WmRect> {
        let n = page.rows.len();
        if n == 0 || n > self.capacity() {
            return None;
        }
        let text = if page.paged() {
            LIST_TEXT_MAX
        } else {
            text_width.ceil().clamp(1.0, LIST_TEXT_MAX)
        };
        let width = (((text + 2.0 * (LIST_PAD.0 + TEXT_PAD)) * self.scale).ceil() as i32).min(self.area.width());
        let height = ((n as f32 * LIST_ROW + 2.0 * LIST_PAD.1) * self.scale).ceil() as i32;
        let area = self.area;
        let center = |start: i32, end: i32, len: i32, lo: i32, hi: i32| {
            start.midpoint(end).saturating_sub(len / 2).clamp(lo, hi - len)
        };
        let x = match self.edge {
            PanelEdge::Left => area.left,
            PanelEdge::Right => area.right - width,
            _ => center(self.anchor.left, self.anchor.right, width, area.left, area.right),
        };
        let y = match self.edge {
            PanelEdge::Top => area.top,
            PanelEdge::Bottom => area.bottom - height,
            _ => center(self.anchor.top, self.anchor.bottom, height, area.top, area.bottom),
        };
        Some(WmRect::new(x, y, x + width, y + height))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Primary,
    Middle,
}

#[derive(Default)]
pub struct WindowPage {
    targets: Vec<isize>,
    pub rows: Vec<String>,
    first: usize,
    visible: usize,
    wheel: i32,
    press: Option<(usize, Button)>,
}

impl WindowPage {
    pub fn open(&mut self, handles: impl IntoIterator<Item = isize>) {
        self.clear();
        self.targets.extend(handles);
    }

    pub fn clear(&mut self) {
        self.press = None;
        self.targets.clear();
        self.rows.clear();
        self.first = 0;
        self.visible = 0;
        self.wheel = 0;
    }

    /// Keep one real target even if there is only room for one row. In
    /// that case the wheel still reaches the rest without a footer.
    pub fn fit(&mut self, capacity: usize) {
        // Relayout or refreshed titles can move a row under the pointer.
        self.press = None;
        let total = self.targets.len();
        let footer = total > capacity && capacity > 1;
        self.visible = total.min(capacity - usize::from(footer));
        self.first = self.first.min(total - self.visible);
        self.rows.resize_with(self.visible + usize::from(footer), String::new);
        if footer {
            let end = self.first + self.visible;
            let action = if end == total { "Back to first" } else { "Next" };
            let label = &mut self.rows[self.visible];
            label.clear();
            let _ = write!(label, "{}–{end} of {total}   ·   {action} ›", self.first + 1);
        }
    }

    /// None means a displayed handle no longer belongs to the hovered app.
    pub fn refresh<'a>(&mut self, mut title: impl FnMut(isize) -> Option<&'a str>) -> Option<bool> {
        let mut changed = false;
        for (label, &handle) in self
            .rows
            .iter_mut()
            .zip(&self.targets[self.first..self.first + self.visible])
        {
            let value = title(handle)?;
            if label != value {
                label.clear();
                label.push_str(value);
                changed = true;
            }
        }
        Some(changed)
    }

    pub fn paged(&self) -> bool {
        self.visible < self.targets.len()
    }

    /// Same half-open row as the Direct2D highlight. Horizontal padding
    /// must never focus or close a window, even on a middle click.
    pub fn hit(&self, x: f32, y: f32, width: f32) -> Option<usize> {
        if !(LIST_PAD.0..width - LIST_PAD.0).contains(&x) {
            return None;
        }
        let row = (y - LIST_PAD.1) / LIST_ROW;
        (row >= 0.0 && row < self.rows.len() as f32).then_some(row as usize)
    }

    /// A button-up event can arrive after a drag from another window.
    /// Arm only a visible row, and never arm the footer for middle-click.
    pub fn press(&mut self, row: Option<usize>, button: Button) {
        self.press = row
            .filter(|&i| i < self.rows.len() && (button == Button::Primary || i < self.visible))
            .map(|i| (i, button));
    }

    pub fn pointer(&mut self, row: Option<usize>) {
        if self.press.is_some_and(|(i, _)| row != Some(i)) {
            self.press = None;
        }
    }

    pub fn release(&mut self, row: Option<usize>, button: Button) -> Option<usize> {
        let pressed = self.press.take()?;
        row.filter(|&i| pressed == (i, button))
    }

    pub fn target(&self, row: usize) -> Option<isize> {
        (row < self.visible).then(|| self.targets[self.first + row])
    }

    /// Jump a full page where possible. Keep the last page full so the
    /// footer does not move under the pointer. The next click wraps around.
    pub fn advance(&mut self, row: usize) -> bool {
        if row != self.visible || row >= self.rows.len() {
            return false;
        }
        self.press = None;
        let end = self.first + self.visible;
        self.first = if end == self.targets.len() {
            0
        } else {
            end.min(self.targets.len() - self.visible)
        };
        self.wheel = 0;
        true
    }

    pub fn scroll(&mut self, delta: i16) -> bool {
        const NOTCH: i32 = 120;
        self.press = None;
        self.wheel += i32::from(delta);
        let steps = self.wheel / NOTCH;
        self.wheel %= NOTCH;
        let first = self
            .first
            .saturating_add_signed(-steps as isize)
            .min(self.targets.len() - self.visible);
        let changed = first != self.first;
        self.first = first;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_window_reachable_and_the_footer_is_not_a_target() {
        let mut page = WindowPage::default();
        for count in 1..=125 {
            for capacity in 2..=25 {
                page.open(0..count as isize);
                let mut seen = vec![false; count];
                for _ in 0..=count {
                    page.fit(capacity);
                    assert_eq!(page.rows.len(), count.min(capacity));
                    for i in 0..page.visible {
                        let handle = page.target(i).unwrap();
                        seen[handle as usize] = true;
                        assert!(!page.advance(i));
                    }
                    assert_eq!(page.target(page.visible), None);
                    if !page.advance(page.visible) || page.first == 0 {
                        break;
                    }
                }
                assert!(seen.iter().all(|v| *v));
                assert_eq!(page.first, 0);
            }
        }
    }

    #[test]
    fn a_narrow_row_reduces_its_gutter_without_eating_the_label() {
        assert_eq!(super::text_inset(280.0), 8.0);
        assert_eq!(super::text_inset(-1.0), 0.0);
        for quarter in 1..=4096 {
            let width = quarter as f32 * 0.25;
            let gutter = super::text_inset(width);
            assert!(width - 2.0 * gutter >= width * 0.5);
            assert!((0.0..=8.0).contains(&gutter));
        }
    }

    #[test]
    fn a_click_requires_one_matching_press_and_release_inside_the_same_row() {
        use Button::{Middle, Primary};
        let mut page = WindowPage::default();
        page.open([10, 20, 30, 40]);
        page.fit(3);
        for down in [Primary, Middle] {
            for up in [Primary, Middle] {
                for start in [None, Some(0), Some(1), Some(2), Some(3)] {
                    for end in [None, Some(0), Some(1), Some(2), Some(3)] {
                        page.press(start, down);
                        let expected =
                            start.filter(|&i| start == end && down == up && (i < 2 || (i == 2 && down == Primary)));
                        assert_eq!(page.release(end, up), expected);
                        assert_eq!(page.release(end, up), None);
                    }
                }
            }
        }
    }

    #[test]
    fn dragging_paging_relayout_and_reopening_cancel_armed_window_actions() {
        for button in [Button::Primary, Button::Middle] {
            for event in 0..8 {
                let mut page = WindowPage::default();
                page.open([10, 20, 30, 40]);
                page.fit(3);
                page.press(Some(0), button);
                page.pointer(Some(0));
                match event {
                    0 => page.pointer(None),
                    1 => page.pointer(Some(1)),
                    2 => assert!(page.scroll(-120)),
                    3 => assert!(!page.scroll(10)),
                    4 => assert!(page.advance(2)),
                    5 => page.fit(4),
                    6 => page.clear(),
                    _ => page.open([50, 60]),
                }
                page.pointer(Some(0));
                assert_eq!(page.release(Some(0), button), None);
            }
        }
    }

    #[test]
    fn wheel_accumulates_partial_deltas_and_clamps_both_ends() {
        let mut page = WindowPage::default();
        page.open([11, 37, 40]);
        page.fit(1);
        assert!(!page.scroll(-80));
        assert!(page.scroll(-40));
        assert_eq!(page.target(0), Some(37));
        assert!(page.scroll(i16::MIN));
        assert_eq!(page.target(0), Some(40));
        assert!(!page.scroll(-120));
        assert!(page.scroll(i16::MAX));
        assert_eq!(page.target(0), Some(11));
        page.clear();
        page.fit(0);
        assert_eq!(page.hit(50.0, LIST_PAD.1, 100.0), None);
        assert_eq!(page.target(0), None);
        assert!(!page.scroll(-120));
    }

    #[test]
    fn displayed_order_survives_title_and_foreground_changes() {
        let mut page = WindowPage::default();
        page.open([8, 5, 3, 1]);
        page.fit(3);
        let reordered = [(5, "two"), (1, "four"), (8, "one"), (3, "three")];
        let title = |id| reordered.iter().find(|e| e.0 == id).map(|e| e.1);
        assert_eq!(page.refresh(title), Some(true));
        assert_eq!(&page.rows[..2], ["one", "two"]);
        assert_eq!(page.refresh(title), Some(false));
        for x in [-40.0, 0.0, LIST_PAD.0 - 0.01, 100.0 - LIST_PAD.0, 100.0] {
            assert_eq!(page.hit(x, LIST_PAD.1, 100.0), None);
        }
        assert_eq!(page.hit(LIST_PAD.0, LIST_PAD.1, 100.0), Some(0));
        assert_eq!(page.hit(50.0, LIST_PAD.1 - 0.1, 100.0), None);
        assert_eq!(page.hit(50.0, LIST_PAD.1 + LIST_ROW, 100.0), Some(1));
        assert_eq!(page.hit(50.0, LIST_PAD.1 + 3.0 * LIST_ROW, 100.0), None);
        assert!(page.advance(2));
        page.fit(3);
        assert_eq!(page.refresh(title), Some(true));
        assert_eq!(&page.rows[..2], ["three", "four"]);
        assert_eq!(page.target(0), Some(3));
        assert_eq!(page.refresh(|id| (id != 1).then_some("changed")), None);
        page.fit(8);
        assert_eq!(page.target(0), Some(8));
        assert_eq!(page.rows.len(), 4);
    }
}
