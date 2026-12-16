//! Notification-area overflow. All geometry is local to the current page;
//! only the visible slice is passed to painting, hit testing and app anchors.

use super::{FLYOUT_CELL as CELL, FLYOUT_COLUMNS as COLUMNS, FLYOUT_PAD as PAD};

const FOOTER: f32 = 24.0;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    cols: usize,
    rows: usize,
    count: usize,
    page: usize,
    footer: bool,
    wheel: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Icon(usize),
    Next,
}

impl Grid {
    pub fn fit(self, count: usize, width: f32, height: f32) -> Option<Self> {
        let cols = (((width - 2.0 * PAD) / CELL) as usize).min(COLUMNS).min(count.max(1));
        let available = height - 2.0 * PAD;
        if cols == 0 || available < CELL {
            return None;
        }
        let required = count.max(1).div_ceil(cols);
        let footer = required > (available / CELL) as usize && available >= CELL + FOOTER;
        let usable = if footer { available - FOOTER } else { available };
        let rows = required.min((usable / CELL) as usize);
        let mut next = Self {
            cols,
            rows,
            count,
            page: 0,
            footer,
            wheel: 0,
        };
        // Preserve the first visible icon after a monitor or DPI change.
        next.page = (self.first() / next.capacity()).min(next.pages().saturating_sub(1));
        if self.count == count && self.cols == cols && self.rows == rows {
            next.wheel = self.wheel;
        }
        Some(next)
    }

    fn capacity(self) -> usize {
        self.rows.saturating_mul(self.cols).max(1)
    }
    pub fn pages(self) -> usize {
        self.count.div_ceil(self.capacity()).max(1)
    }
    pub fn first(self) -> usize {
        self.page * self.capacity()
    }
    pub fn visible<T>(self, items: &[T]) -> &[T] {
        let start = self.first();
        let end = start.saturating_add(self.capacity()).min(self.count);
        items.get(start..end).unwrap_or_default()
    }
    pub fn size(self) -> (f32, f32) {
        (
            2.0 * PAD + self.cols as f32 * CELL,
            2.0 * PAD + self.rows as f32 * CELL + if self.footer { FOOTER } else { 0.0 },
        )
    }
    pub fn cell(self, index: usize) -> (f32, f32) {
        let cols = self.cols.max(1);
        (PAD + (index % cols) as f32 * CELL, PAD + (index / cols) as f32 * CELL)
    }
    pub fn footer(self) -> Option<(f32, f32, usize)> {
        let (width, height) = self.size();
        self.footer.then_some((width, height - PAD - FOOTER, self.page + 1))
    }
    pub fn hit(self, x: f32, y: f32) -> Option<Hit> {
        let (width, height) = self.size();
        if !(PAD..width - PAD).contains(&x) || !(PAD..height - PAD).contains(&y) {
            return None;
        }
        if self.footer().is_some_and(|(_, top, _)| y >= top) {
            return Some(Hit::Next);
        }
        let col = ((x - PAD) / CELL) as usize;
        let row = ((y - PAD) / CELL) as usize;
        let local = row * self.cols + col;
        (local < self.count.saturating_sub(self.first())).then_some(Hit::Icon(local))
    }
    pub fn step(&mut self, forward: bool) -> bool {
        if self.pages() == 1 {
            return false;
        }
        self.page = if forward {
            (self.page + 1) % self.pages()
        } else {
            self.page.checked_sub(1).unwrap_or(self.pages() - 1)
        };
        self.wheel = 0;
        true
    }
    pub fn scroll(&mut self, delta: i16) -> bool {
        self.wheel += i32::from(delta);
        let steps = self.wheel / 120;
        self.wheel %= 120;
        let page = self.page.saturating_add_signed(-steps as isize).min(self.pages() - 1);
        let changed = page != self.page;
        self.page = page;
        changed
    }
}

/// Reuse both lists, retaining host order and all overflow entries.
pub fn split_indices(
    eligible: impl IntoIterator<Item = bool>,
    limit: usize,
    inline: &mut Vec<usize>,
    hidden: &mut Vec<usize>,
) {
    inline.clear();
    hidden.clear();
    for (i, promoted) in eligible.into_iter().enumerate() {
        if promoted && inline.len() < limit {
            inline.push(i);
        } else {
            hidden.push(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_cell_minimum_and_five_columns_in_normal_space() {
        let fit = |n| Grid::default().fit(n, 600.0, 800.0).unwrap();
        assert_eq!(fit(0).size(), fit(1).size());
        assert_eq!(fit(3).size(), (2.0 * PAD + 3.0 * CELL, 2.0 * PAD + CELL));
        assert_eq!(fit(6).size(), (2.0 * PAD + 5.0 * CELL, 2.0 * PAD + 2.0 * CELL));
        let (x, y) = fit(7).cell(6);
        assert_eq!((x, y), (PAD + CELL, PAD + CELL));
        assert_eq!(fit(7).hit(x + 1.0, y + 1.0), Some(Hit::Icon(6)));
        assert_eq!(fit(6).hit(x + 1.0, y + 1.0), None);
        assert_eq!(fit(3).hit(PAD - 1.0, 10.0), None);
        assert_eq!(fit(9).hit(PAD + 5.0 * CELL + 1.0, 10.0), None);
        assert_eq!(fit(0).hit(PAD, PAD), None);
        assert!(Grid::default().fit(17, 100.0, 55.0).is_none());
    }

    #[test]
    fn every_icon_is_reachable_once_per_cycle_and_the_pager_has_no_icon() {
        for count in [1, 5, 6, 11, 28, 100, 417] {
            let icons: Vec<_> = (0..count).collect();
            for width in [56.0, 120.0, 200.0, 600.0] {
                for height in [56.0, 80.0, 150.0, 300.0, 689.0] {
                    let mut g = Grid::default().fit(count, width, height).unwrap();
                    let (w, h) = g.size();
                    assert!(w <= width && h <= height);
                    let mut seen = Vec::new();
                    for _ in 0..g.pages() {
                        let visible = g.visible(&icons);
                        for (i, &id) in visible.iter().enumerate() {
                            let (x, y) = g.cell(i);
                            assert_eq!(g.hit(x + CELL / 2.0, y + CELL / 2.0), Some(Hit::Icon(i)));
                            seen.push(id);
                        }
                        if let Some((w, y, _)) = g.footer() {
                            assert_eq!(g.hit(w / 2.0, y + FOOTER / 2.0), Some(Hit::Next));
                        }
                        g.step(true);
                    }
                    assert_eq!(seen, icons);
                    assert_eq!(g.first(), 0);
                }
            }
        }
    }

    #[test]
    fn resizing_never_keeps_stale_hidden_icon_positions() {
        let mut g = Grid::default().fit(120, 216.0, 120.0).unwrap();
        assert!(!g.scroll(-60));
        assert!(g.scroll(-60));
        assert_eq!(g.first(), 10);
        assert!(g.visible(&[1, 2, 3]).is_empty());
        let small = g.fit(3, 216.0, 120.0).unwrap();
        assert_eq!(small.visible(&[7, 8, 9]), [7, 8, 9]);
        assert!(small.footer().is_none());
        assert!(g.scroll(i16::MIN));
        assert_eq!(g.first(), 110);
        assert!(g.step(true));
        assert_eq!(g.first(), 0);
        assert!(g.step(false));
        assert_eq!(g.first(), 110);
    }
    #[test]
    fn compact_tray_preserves_flyout_order_and_recovers_promoted_icons() {
        let (mut inline, mut hidden) = (vec![], vec![]);
        let eligible = [false, true, false, true, false];
        for (limit, row, flyout) in [
            (5, vec![1, 3], vec![0, 2, 4]),
            (1, vec![1], vec![0, 2, 3, 4]),
            (0, vec![], vec![0, 1, 2, 3, 4]),
            (5, vec![1, 3], vec![0, 2, 4]),
        ] {
            split_indices(eligible, limit, &mut inline, &mut hidden);
            assert_eq!(inline, row);
            assert_eq!(hidden, flyout);
        }
        split_indices([], 5, &mut inline, &mut hidden);
        assert!(inline.is_empty() && hidden.is_empty());
    }
}
