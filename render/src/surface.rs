//! Surface control geometry shared by layout, drawing and input.

use crate::Rect;

const CHIP_H: f32 = 24.0;
const CHIP_GAP: f32 = 6.0;
const BUTTON_STEP: f32 = 40.0;

/// Stream option bounds in model order. This also lets the painter stop as
/// soon as the next line is out of view. No names or rectangles are copied.
pub fn chip_rects<T>(rect: &Rect, options: &[(String, T)]) -> impl Iterator<Item = Rect> {
    let (left, right) = (rect.x + 48.0, rect.x + rect.w - 12.0);
    let available = (right - left).max(0.0);
    let (mut x, mut y) = (left, rect.y + 42.0);
    options.iter().map(move |(name, _)| {
        let w = (name.chars().count() as f32 * 6.6 + 24.0).max(56.0).min(available);
        if x + w > right && x > left {
            x = left;
            y += CHIP_H + CHIP_GAP;
        }
        let chip = Rect::new(x, y, w, CHIP_H);
        x += w + CHIP_GAP;
        chip
    })
}

/// Return original indexes even when clipping away earlier lines. Rectangles
/// are sorted by line, so nothing below the viewport needs measuring.
pub fn visible_chips<'a, T>(
    rect: &Rect,
    options: &'a [(String, T)],
    scroll: f32,
    view_h: f32,
) -> impl Iterator<Item = (usize, Rect, &'a str)> {
    chip_rects(rect, options)
        .enumerate()
        .take_while(move |(_, chip)| chip.y < scroll + view_h)
        .filter(move |(_, chip)| chip.bottom() > scroll && chip.w > 0.0)
        .map(|(index, chip)| (index, chip, options[index].0.as_str()))
}

pub fn button_strip_left(rect: &Rect, count: usize) -> f32 {
    rect.x + rect.w - 16.0 - count as f32 * BUTTON_STEP
}

pub fn button_rects(rect: &Rect, count: usize) -> impl Iterator<Item = Rect> {
    let left = button_strip_left(rect, count) + 8.0;
    let y = rect.y + rect.h / 2.0 - 16.0;
    (0..count).map(move |stop| Rect::new(left + stop as f32 * BUTTON_STEP, y, 32.0, 32.0))
}

/// Show the focused bounds with the least movement. A control that cannot
/// fit should not oscillate between its top and bottom on successive updates.
pub fn scroll_to(rect: &Rect, scroll: f32, view_h: f32) -> f32 {
    if rect.h > view_h || rect.y < scroll {
        rect.y
    } else if rect.bottom() > scroll + view_h {
        rect.bottom() - view_h
    } else {
        scroll
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_options_stay_within_available_width() {
        let options = [
            ("Speakers".into(), ()),
            ("Headphones (Bluetooth)".into(), ()),
            ("Monitor".into(), ()),
        ];
        for width in [60.0, 78.0, 116.0, 300.0, 664.0] {
            let rect = Rect::new(8.0, 12.0, width, 0.0);
            let chips: Vec<_> = chip_rects(&rect, &options).collect();
            assert_eq!(chips[0].y, 54.0);
            if width == 300.0 {
                assert!(chips[1].y > chips[0].y || chips[2].y > chips[0].y);
            }
            assert!(chips.iter().all(|c| c.w >= 0.0 && c.x + c.w <= rect.x + width - 12.0));
        }
        assert_eq!(chip_rects::<()>(&Rect::new(0.0, 0.0, 1.0, 0.0), &[]).count(), 0);
    }

    #[test]
    fn button_hit_regions_exclude_the_gaps_and_share_no_edges() {
        let tile = Rect::new(10.0, 25.0, 664.0, 64.0);
        for count in 0..=5 {
            for (stop, button) in button_rects(&tile, count).enumerate() {
                assert_eq!(
                    button_rects(&tile, count).position(|b| b.contains(button.center_x(), 57.0)),
                    Some(stop)
                );
                for x in [button.x + button.w, button.x + button.w + 4.0] {
                    assert!(button_rects(&tile, count).all(|b| !b.contains(x, 57.0)));
                }
                assert!(!button.contains(button.x, button.bottom()));
            }
        }
    }

    #[test]
    fn keyboard_focus_follows_each_wrapped_option_in_both_directions() {
        let options: Vec<_> = (0..100)
            .map(|n| (format!("Output {n} – Long monitor name"), ()))
            .collect();
        let tile = Rect::new(0.0, 30.0, 664.0, 0.0);
        for view_h in [52.0, 104.0, 156.0, 520.0] {
            let mut scroll = 0.0;
            for index in (0..100).chain((0..100).rev()) {
                let chip = chip_rects(&tile, &options).nth(index).unwrap();
                scroll = scroll_to(&chip, scroll, view_h);
                assert!(chip.y >= scroll && chip.bottom() <= scroll + view_h);
                assert_eq!(scroll_to(&chip, scroll, view_h), scroll);
                let y = chip.y + 12.0 - scroll;
                assert_eq!(
                    chip_rects(&tile, &options).position(|c| c.contains(chip.center_x(), y + scroll)),
                    Some(index)
                );
            }
        }
    }

    #[test]
    fn clipping_keeps_original_indexes_and_omits_invisible_lines() {
        let options: Vec<_> = (0..100)
            .map(|n| (format!("Output {n} – Long monitor name"), ()))
            .collect();
        let tile = Rect::new(0.0, 0.0, 664.0, 0.0);
        let mut scroll = 0.0;
        let mut visible = 0;
        for index in (0..100).chain((0..100).rev()) {
            let focused = chip_rects(&tile, &options).nth(index).unwrap();
            scroll = scroll_to(&focused, scroll, 156.0);
            let mut saw_focus = false;
            for (i, chip, name) in visible_chips(&tile, &options, scroll, 156.0) {
                assert_eq!(name, options[i].0);
                assert!(chip.bottom() > scroll && chip.y < scroll + 156.0);
                saw_focus |= i == index;
                visible += 1;
            }
            assert!(saw_focus);
        }
        assert_eq!(visible, 2_364);
    }

    #[test]
    fn oversized_non_choice_widgets_anchor_at_the_top() {
        let tile = Rect::new(0.0, 10.0, 640.0, 104.0);
        let scroll = scroll_to(&tile, 0.0, 52.0);
        assert_eq!(scroll, 10.0);
        assert_eq!(scroll_to(&tile, scroll, 52.0), scroll);
    }
}
