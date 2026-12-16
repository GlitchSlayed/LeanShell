//! Physical screen fixtures exercise the same layout and target selection
//! as the native dock, without enumerating windows or touching the desktop.

use leanshell_core::dock::{
    AppLayout, FLYOUT_CELL, LIST_PAD, LIST_ROW, PanelSpan, SlotBudget, margin, parts, slot,
    tray_page::{Grid, Hit},
    window_list_rows,
    window_page::WindowPage,
};

const DPIS: [u32; 8] = [96, 120, 144, 168, 192, 216, 240, 288];

#[test]
fn no_app_and_status_control_share_a_center() {
    let mut centers = 0;
    for pixels in [720, 768, 900, 1024, 1080, 1440, 1600, 1920, 2560, 3840] {
        for dpi in [96, 120, 144, 168, 192] {
            for scale in [0.75, 1.0, 1.25] {
                for tray in [None, Some(0), Some(2), Some(5)] {
                    for show_search in [false, true] {
                        for has_divider in [false, true] {
                            for (panel, center) in [(false, false), (true, false), (true, true)] {
                                let budget = SlotBudget {
                                    panel,
                                    show_search,
                                    has_divider,
                                };
                                centers += check_strip(pixels, dpi, scale, tray, budget, center);
                            }
                        }
                    }
                }
            }
        }
    }
    println!("Checked {centers} app and status centers");
}

fn check_strip(pixels: i32, dpi: u32, scale: f32, tray: Option<usize>, budget: SlotBudget, center: bool) -> usize {
    let d = dpi as f32 / 96.0;
    let fixed = parts(tray.map(|_| 0), true, true);
    let (fit, limit) = budget.fit(pixels, d, scale, &fixed);
    let visible = parts(tray.map(|count| count.min(limit)), true, true);
    let count = fit.capacity(pixels, d, scale, &visible);
    let span = (pixels as f32 - 2.0 * (margin(scale) * d).round()) / d;
    let panel = fit.panel.then(|| PanelSpan::new(span, &visible, scale));
    let mut centers = 0;
    for vertical in [false, true] {
        let layout = AppLayout {
            count,
            pinned: usize::from(fit.has_divider).min(count),
            show_search: fit.show_search,
            panel,
            center_apps: center,
            vertical,
        };
        let physical_center = |main: f32| {
            let value = (main * d).round() / d;
            if vertical { (10.0, value) } else { (value, 10.0) }
        };
        if panel.is_none() {
            assert!((layout.total_width(&visible, scale) * d).ceil() <= pixels as f32);
        }
        let status = layout.part_left(visible[0], &visible, scale).unwrap();
        for i in layout.first_slot()..=count {
            let start = layout.left(i, scale);
            assert!(start >= 0.0 && start + slot(scale) <= status);
            let (x, y) = physical_center(start + slot(scale) / 2.0);
            assert_eq!(layout.hit(x, y, scale), Some(i));
            assert_eq!(layout.part_hit(x, y, &visible, scale), None);
            centers += 1;
        }
        for &part in visible.iter() {
            let start = layout.part_left(part, &visible, scale).unwrap();
            let (x, y) = physical_center(start + part.width_scaled(scale) / 2.0);
            assert_eq!(layout.hit(x, y, scale), None);
            assert_eq!(layout.part_hit(x, y, &visible, scale), Some(part));
            centers += 1;
        }
    }
    centers
}

#[test]
fn notification_pages_keep_each_icon_reachable_in_host_order() {
    let mut anchors = 0;
    for dpi in DPIS {
        let scale = dpi as f32 / 96.0;
        for width in [136, 216, 320, 600, 1080] {
            for height in [120, 176, 410, 650, 910, 2000] {
                for count in [0, 1, 3, 5, 6, 39, 100, 276] {
                    let Some(mut grid) = Grid::default().fit(count, width as f32 / scale, height as f32 / scale) else {
                        assert!(
                            (width.min(height) as f32 / scale) < FLYOUT_CELL + 2.0 * leanshell_core::dock::FLYOUT_PAD
                        );
                        continue;
                    };
                    let (w, h) = grid.size();
                    assert!((w * scale).round() <= width as f32 && (h * scale).round() <= height as f32);
                    let icons: Vec<_> = (0..count).collect();
                    let mut seen = 0;
                    for _ in 0..grid.pages() {
                        for (i, &id) in grid.visible(&icons).iter().enumerate() {
                            assert_eq!(id, seen);
                            seen += 1;
                            let (x, y) = grid.cell(i);
                            let center = |v: f32| ((v + FLYOUT_CELL / 2.0) * scale).round() / scale;
                            assert_eq!(grid.hit(center(x), center(y)), Some(Hit::Icon(i)));
                            anchors += 1;
                        }
                        if let Some((width, top, _)) = grid.footer() {
                            assert_eq!(grid.hit(width / 2.0, top + 10.0), Some(Hit::Next));
                        }
                        grid.step(true);
                    }
                    assert_eq!(seen, count);
                }
            }
        }
    }
    println!("Checked {anchors} notification anchors");
}

#[test]
fn every_window_can_be_selected_even_on_one_row_displays() {
    let mut hits = 0;
    for dpi in DPIS {
        let scale = dpi as f32 / 96.0;
        for available in [30, 60, 150, 270, 444, 700, 1024] {
            let capacity = window_list_rows(available, scale, LIST_PAD.1);
            if capacity == 0 {
                continue;
            }
            for total in [1, 2, 7, 31, 77, 100, 239] {
                let mut page = WindowPage::default();
                page.open(0..total);
                let mut seen = std::collections::BTreeSet::new();
                for _ in 0..total {
                    page.fit(capacity);
                    assert!(page.rows.len() <= capacity);
                    for index in 0..page.rows.len() {
                        let y = ((LIST_PAD.1 + (index as f32 + 0.5) * LIST_ROW) * scale).round() as i32;
                        assert!(y < available);
                        let row = page.hit(y as f32 / scale).unwrap();
                        assert_eq!(row, index);
                        if let Some(target) = page.target(row) {
                            seen.insert(target);
                        } else {
                            assert_eq!(index, page.rows.len() - 1);
                        }
                        hits += 1;
                    }
                    if seen.len() == total as usize {
                        break;
                    }
                    assert!(if capacity == 1 {
                        page.scroll(-120)
                    } else {
                        page.advance(capacity - 1)
                    });
                }
                assert_eq!(seen.len(), total as usize);
            }
        }
    }
    println!("Checked {hits} window row centers");
}
