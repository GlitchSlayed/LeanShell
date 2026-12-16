//! Keep the initial window order stable while the foreground changes. Only
//! visible rows own labels; the navigation row never owns a window handle.

use super::logic::{LIST_PAD, LIST_ROW};
use std::fmt::Write;

#[derive(Default)]
pub struct WindowPage {
    targets: Vec<isize>,
    pub rows: Vec<String>,
    first: usize,
    visible: usize,
    wheel: i32,
}

impl WindowPage {
    pub fn open(&mut self, handles: impl IntoIterator<Item = isize>) {
        self.clear();
        self.targets.extend(handles);
    }

    pub fn clear(&mut self) {
        self.targets.clear();
        self.rows.clear();
        self.first = 0;
        self.visible = 0;
        self.wheel = 0;
    }

    /// Keep one real target even if there is only room for one row. In
    /// that case the wheel still reaches the rest without a footer.
    pub fn fit(&mut self, capacity: usize) {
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

    pub fn hit(&self, y: f32) -> Option<usize> {
        let row = (y - LIST_PAD.1) / LIST_ROW;
        (row >= 0.0 && row < self.rows.len() as f32).then_some(row as usize)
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
        assert_eq!(page.hit(LIST_PAD.1), None);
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
        assert_eq!(page.hit(LIST_PAD.1 - 0.1), None);
        assert_eq!(page.hit(LIST_PAD.1 + LIST_ROW), Some(1));
        assert_eq!(page.hit(LIST_PAD.1 + 3.0 * LIST_ROW), None);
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
