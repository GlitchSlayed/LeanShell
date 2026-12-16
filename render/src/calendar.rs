//! The calendar uses the same DIP rectangles for drawing, scrolling and picking.

use crate::Rect;
use leanshell_core::calendar::{Change, View};

const PAD: f32 = 8.0;
const HEADER: f32 = 32.0;
const LABEL: f32 = 20.0;
const ROW: f32 = 32.0;

pub fn height(view: View) -> f32 {
    PAD * 2.0 + HEADER + LABEL + ROW * view.rows() as f32
}

pub fn title(r: &Rect) -> Rect {
    Rect::new(r.x + 14.0, r.y + PAD, r.w - 238.0, HEADER)
}

pub fn buttons(r: &Rect, view: View) -> [(Rect, &'static str, Change); 4] {
    let right = r.x + r.w - PAD;
    let button = |offset, width| Rect::new(right - offset, r.y + PAD, width, HEADER);
    [
        (
            button(208.0, 60.0),
            if view.expanded { "Week" } else { "Month" },
            Change::Toggle,
        ),
        (button(144.0, 64.0), "Today", Change::Today),
        (button(76.0, 36.0), "‹", Change::PreviousMonth),
        (button(36.0, 36.0), "›", Change::NextMonth),
    ]
}

pub fn weekday(r: &Rect, column: usize) -> Rect {
    // Whole DIP columns avoid tiny holes at shared horizontal edges.
    let w = ((r.w - PAD * 2.0) / 7.0).floor();
    let x = r.x + (r.w - 7.0 * w) / 2.0;
    Rect::new(x + w * column as f32, r.y + PAD + HEADER, w, LABEL)
}

pub fn cell(r: &Rect, index: usize) -> Rect {
    let label = weekday(r, index % 7);
    Rect::new(label.x, label.bottom() + (index / 7) as f32 * ROW, label.w, ROW)
}

pub fn hit(r: &Rect, view: View, x: f32, y: f32) -> Option<Change> {
    if !r.contains(x, y) {
        return None;
    }
    for (button, _, action) in buttons(r, view) {
        if button.contains(x, y) {
            return Some(action);
        }
    }
    let first = cell(r, 0);
    if x < first.x || y < first.y {
        return None;
    }
    let column = ((x - first.x) / first.w) as usize;
    let row = ((y - first.y) / ROW) as usize;
    if column >= 7 || row >= view.rows() {
        return None;
    }
    view.cell(row * 7 + column).map(Change::Select)
}

#[cfg(test)]
mod tests {
    use super::*;
    use leanshell_core::calendar::{Cursor, Date};

    #[test]
    fn dates_and_header_buttons_are_separate_edge_to_edge() {
        for expanded in [true, false] {
            let view = Cursor::default().view(Date::new(2026, 8, 31).unwrap(), 0, expanded);
            let rect = Rect::new(8.0, 0.5, crate::layout::surface_width(), height(view));
            for index in 0..view.rows() * 7 {
                let date = cell(&rect, index);
                let change = view.cell(index).map(Change::Select);
                assert_eq!(hit(&rect, view, date.x, date.y), change);
                assert_eq!(hit(&rect, view, date.x + date.w - 0.01, date.bottom() - 0.01), change);
                if index % 7 == 6 {
                    assert_eq!(hit(&rect, view, date.x + date.w, date.y), None);
                }
            }
            for (b, _, change) in buttons(&rect, view) {
                assert_eq!(hit(&rect, view, b.center_x(), b.y + 1.0), Some(change));
                assert!(b.x >= title(&rect).x + title(&rect).w);
            }
            let label = weekday(&rect, 0);
            assert_eq!(hit(&rect, view, label.x, label.y), None);
            assert_eq!(hit(&rect, view, label.x, rect.bottom() - 1.0), None);
        }
    }
}
