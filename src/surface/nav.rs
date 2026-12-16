//! Lays widgets out in rows and moves the focus between them.

use super::{Input, Widget};

pub const GAP: f32 = 8.0;

pub use leanshell_render::{
    Rect,
    surface::{button_rects, button_strip_left, chip_rects, scroll_to, visible_chips},
};

pub fn height(widget: &Widget, width: f32) -> f32 {
    if let Input::Calendar { view, .. } = widget.input {
        return leanshell_render::calendar::height(view);
    }
    if widget.quiet {
        return if widget.footer && !widget.detail.is_empty() {
            64.0
        } else if widget.editor.is_some() {
            88.0
        } else if matches!(
            widget.input,
            Input::Slider { .. } | Input::SampleSlider(_) | Input::Buttons { .. }
        ) {
            64.0
        } else {
            44.0
        };
    }
    match &widget.input {
        Input::Slider { .. } | Input::SampleSlider(_) => 56.0,
        Input::Choice { options, .. } => {
            let rect = Rect {
                x: 0.0,
                y: 0.0,
                w: width,
                h: 0.0,
            };
            chip_rects(&rect, options)
                .last()
                .map_or(76.0, |chip| chip.bottom() + 10.0)
        }
        Input::Buttons { .. } => 64.0,
        _ => 68.0,
    }
}

/// Hit testing is relative to the current surface, not the preceding paint.
pub fn stop_at(widget: &Widget, rect: &Rect, x: f32, y: f32) -> Option<usize> {
    match &widget.input {
        Input::Choice { options, .. } => chip_rects(rect, options).position(|r| r.contains(x, y)),
        Input::Buttons { buttons } => button_rects(rect, buttons.len()).position(|r| r.contains(x, y)),
        _ => None,
    }
}

/// Keep the entire control in view when possible. Otherwise follow its cursor.
pub fn focus_rect(widget: &Widget, rect: &Rect, stop: usize, view_h: f32) -> Rect {
    if rect.h <= view_h {
        return *rect;
    }
    match &widget.input {
        Input::Calendar { view, .. } => Some(leanshell_render::calendar::cell(rect, view.selected_index())),
        Input::Choice { options, .. } => chip_rects(rect, options).nth(stop),
        Input::Buttons { buttons } => button_rects(rect, buttons.len()).nth(stop),
        _ => None,
    }
    .unwrap_or(*rect)
}

/// Wide widgets take a row; others fill two columns. A half widget alone in
/// its row stays half width, so the columns line up.
pub fn layout(widgets: &[Widget], width: f32) -> Vec<Rect> {
    let half = (width - GAP) / 2.0;
    let mut rects: Vec<Rect> = Vec::with_capacity(widgets.len());
    let (mut y, mut column) = (0.0, 0);
    for (index, widget) in widgets.iter().enumerate() {
        let h = height(widget, if widget.wide { width } else { half });
        if widget.wide {
            if column == 1 {
                y += GAP + rects[index - 1].h;
                column = 0;
            }
            rects.push(Rect { x: 0.0, y, w: width, h });
            y += h + GAP;
        } else if column == 0 {
            rects.push(Rect { x: 0.0, y, w: half, h });
            column = 1;
        } else {
            rects.push(Rect {
                x: half + GAP,
                y,
                w: half,
                h,
            });
            y += h.max(rects[index - 1].h) + GAP;
            column = 0;
        }
    }
    rects
}

/// A slider's track, from its left to its right end, relative to the surface.
pub fn slider_track(rect: &Rect) -> (f32, f32) {
    (rect.x + 48.0, rect.x + rect.w - 16.0)
}

/// Leave eight DIPs around the thumb so rounding a zero-percent press
/// to display pixels cannot toggle mute on either surface.
pub fn slider_grab_start(rect: &Rect) -> f32 {
    slider_track(rect).0 - 8.0
}

/// The slider value at surface coordinate `x`.
pub fn slider_value(rect: &Rect, x: f32) -> u32 {
    let (x0, x1) = slider_track(rect);
    (((x - x0) / (x1 - x0)).clamp(0.0, 1.0) * 100.0).round() as u32
}

/// Total height of the laid-out widgets.
pub fn content_height(rects: &[Rect]) -> f32 {
    rects.iter().map(Rect::bottom).fold(0.0, f32::max)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

/// The widget nearest to `from` in `direction`, or `None` at the edge.
pub fn neighbour(rects: &[Rect], from: usize, direction: Direction) -> Option<usize> {
    let current = rects.get(from)?;
    let candidates = rects.iter().enumerate().filter(|(i, r)| {
        *i != from
            && match direction {
                Direction::Up => r.bottom() <= current.y,
                Direction::Down => r.y >= current.bottom(),
                Direction::Left => r.y == current.y && r.x < current.x,
                Direction::Right => r.y == current.y && r.x > current.x,
            }
    });
    // Prefer the nearest row, then the closest column.
    candidates
        .min_by(|(_, a), (_, b)| {
            let distance = |r: &Rect| {
                let dy = (r.y - current.y).abs();
                let dx = (r.center_x() - current.center_x()).abs();
                (dy, dx)
            };
            distance(a).partial_cmp(&distance(b)).unwrap()
        })
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::Target;

    fn tile(label: &str) -> Widget {
        Widget {
            id: label.into(),
            quiet: false,
            footer: false,
            editor: None,
            label: label.into(),
            detail: String::new(),
            glyph: "",
            icon: None,
            wide: false,
            input: Input::Info { value: String::new() },
        }
    }

    fn slider(label: &str) -> Widget {
        Widget {
            wide: true,
            input: Input::Slider {
                value: 0,
                muted: false,
                target: Target::Master,
            },
            ..tile(label)
        }
    }

    #[test]
    fn lays_out_two_columns_and_full_rows() {
        let widgets = [tile("a"), tile("b"), slider("c"), tile("d"), slider("e")];
        let rects = layout(&widgets, 200.0);
        assert_eq!((rects[0].x, rects[0].y, rects[0].w), (0.0, 0.0, 96.0));
        assert_eq!((rects[1].x, rects[1].y), (104.0, 0.0));
        assert_eq!((rects[2].y, rects[2].w), (76.0, 200.0));
        assert_eq!((rects[3].y, rects[3].w), (140.0, 96.0));
        // A half tile alone in its row moves the next wide widget down.
        assert_eq!(rects[4].y, 216.0);
        assert_eq!(content_height(&rects), 272.0);
    }

    #[test]
    fn moves_focus_by_direction() {
        let widgets = [tile("a"), tile("b"), slider("c"), tile("d")];
        let rects = layout(&widgets, 200.0);
        assert_eq!(neighbour(&rects, 0, Direction::Right), Some(1));
        assert_eq!(neighbour(&rects, 1, Direction::Left), Some(0));
        assert_eq!(neighbour(&rects, 1, Direction::Down), Some(2));
        assert_eq!(neighbour(&rects, 2, Direction::Up), Some(0));
        assert_eq!(neighbour(&rects, 2, Direction::Down), Some(3));
        assert_eq!(neighbour(&rects, 3, Direction::Down), None);
        assert_eq!(neighbour(&rects, 0, Direction::Left), None);
    }

    #[test]
    fn choosing_a_wrapped_output_uses_current_geometry() {
        use crate::commands::Command;
        let mut widget = tile("Output");
        widget.wide = true;
        widget.input = Input::Choice {
            options: (0..100)
                .map(|n| {
                    (
                        format!("Output {n} – Long monitor name"),
                        Command::Output(n.to_string()),
                    )
                })
                .collect(),
            selected: 0,
        };
        let bounds = layout(std::slice::from_ref(&widget), 664.0)[0];
        assert_eq!(focus_rect(&widget, &bounds, 0, bounds.h), bounds);
        let mut scroll = 0.0;
        for stop in (0..100).chain((0..100).rev()) {
            let cursor = focus_rect(&widget, &bounds, stop, 156.0);
            scroll = scroll_to(&cursor, scroll, 156.0);
            assert!(cursor.y >= scroll && cursor.bottom() <= scroll + 156.0);
            assert_eq!(
                stop_at(&widget, &bounds, cursor.center_x(), cursor.y + 12.0),
                Some(stop)
            );
            assert!(stop_at(&widget, &bounds, cursor.center_x(), cursor.bottom()).is_none());
        }
        assert!(stop_at(&widget, &bounds, 8.0, 8.0).is_none());
    }

    #[test]
    fn scrolls_focus_into_view() {
        let rect = Rect {
            x: 0.0,
            y: 300.0,
            w: 10.0,
            h: 50.0,
        };
        assert_eq!(scroll_to(&rect, 0.0, 200.0), 150.0);
        assert_eq!(scroll_to(&rect, 320.0, 200.0), 300.0);
        assert_eq!(scroll_to(&rect, 200.0, 200.0), 200.0);
    }
}
