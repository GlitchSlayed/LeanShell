//! Native bounds and app-facing positions for visible notification icons.

use super::{PanelEdge, State, logic, tray};
use crate::tray_host;
pub(super) use leanshell_core::dock::tray_page::{Grid, Hit};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, HWND_TOPMOST, SWP_NOACTIVATE, SetWindowPos};

impl State {
    /// A flyout cell's rectangle on screen, in physical pixels.
    pub(super) fn cell_rect(&self, index: usize) -> RECT {
        let scale = self.dpi as f32 / 96.0;
        let mut flyout = RECT::default();
        // SAFETY: the popup handle belongs to this dock and flyout is writable.
        let _ = unsafe { GetWindowRect(self.flyout, &mut flyout) };
        let (left, top) = self.flyout_grid.cell(index);
        let px = |dip: f32| (dip * scale).round() as i32;
        RECT {
            left: flyout.left + px(left),
            top: flyout.top + px(top),
            right: flyout.left + px(left + logic::FLYOUT_CELL),
            bottom: flyout.top + px(top + logic::FLYOUT_CELL),
        }
    }

    /// Tells the tray host where icons are, for apps that place their
    /// windows by Shell_NotifyIconGetRect. Hidden icons point at the chevron.
    pub(super) fn publish_rects(&self) {
        let Some(host) = &self.tray_host else { return };
        let mut rects = tray_host::Rects {
            fallback: self.part_rect(logic::Part::Chevron),
            ..Default::default()
        };
        for (position, &index) in self.inline.iter().enumerate() {
            if let Some(rect) = self.part_rect(logic::Part::Tray(position)) {
                rects.icons.insert(self.tray[index].icon.key(), rect);
            }
        }
        if self.flyout_open {
            for (position, &index) in self.flyout_grid.visible(&self.hidden).iter().enumerate() {
                rects
                    .icons
                    .insert(self.tray[index].icon.key(), self.cell_rect(position));
            }
        }
        host.set_rects(rects);
    }

    pub(super) fn flyout_page_changed(&mut self) {
        self.flyout_hover = None;
        if matches!(self.tip_target, Some(tray::Tip::Flyout(_))) {
            self.hide_tip();
        }
        self.publish_rects();
        // SAFETY: the popup belongs to this UI thread and remains open.
        unsafe {
            let _ = InvalidateRect(Some(self.flyout), None, false);
        }
    }

    /// Fit the popup between its opening edge and the opposite work-area edge.
    pub(super) fn layout_flyout(&mut self) {
        let scale = self.dpi as f32 / 96.0;
        let Some(chevron) = self.part_rect(logic::Part::Chevron) else {
            self.close_flyout();
            return;
        };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: the dock window is live and info includes its initialized size.
        if !unsafe { GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST), &mut info) }.as_bool() {
            self.close_flyout();
            return;
        }
        let margin = (logic::FLYOUT_GAP * scale).round() as i32;
        let monitor = info.rcWork;
        let dock_h = self.height;
        let mut available_w = monitor.right - monitor.left;
        let mut available_h = monitor.bottom - monitor.top;
        match self.effective_edge() {
            PanelEdge::Top => available_h = monitor.bottom - self.top - dock_h,
            PanelEdge::Bottom => available_h = self.top - monitor.top,
            PanelEdge::Left => available_w = monitor.right - self.left - self.width,
            PanelEdge::Right => available_w = self.left - monitor.left,
        }
        let Some(grid) = self.flyout_grid.fit(
            self.hidden.len(),
            (available_w - 2 * margin) as f32 / scale,
            (available_h - 2 * margin) as f32 / scale,
        ) else {
            self.close_flyout();
            return;
        };
        if self.flyout_grid != grid {
            self.flyout_hover = None;
            if matches!(self.tip_target, Some(tray::Tip::Flyout(_))) {
                self.hide_tip();
            }
        }
        self.flyout_grid = grid;
        let (width, height) = grid.size();
        let (width, height) = ((width * scale).round() as i32, (height * scale).round() as i32);
        let (x, y) = match self.effective_edge() {
            PanelEdge::Top => (
                ((chevron.left + chevron.right - width) / 2)
                    .min(monitor.right - margin - width)
                    .max(monitor.left + margin),
                self.top + dock_h + margin,
            ),
            PanelEdge::Bottom => (
                ((chevron.left + chevron.right - width) / 2)
                    .min(monitor.right - margin - width)
                    .max(monitor.left + margin),
                self.top - margin - height,
            ),
            PanelEdge::Left => (
                self.left + self.width + margin,
                ((chevron.top + chevron.bottom - height) / 2)
                    .min(monitor.bottom - margin - height)
                    .max(monitor.top + margin),
            ),
            PanelEdge::Right => (
                self.left - margin - width,
                ((chevron.top + chevron.bottom - height) / 2)
                    .min(monitor.bottom - margin - height)
                    .max(monitor.top + margin),
            ),
        };
        // SAFETY: this thread owns the flyout and its bounds are in physical screen pixels.
        unsafe {
            let _ = SetWindowPos(self.flyout, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE);
            let _ = InvalidateRect(Some(self.flyout), None, false);
        }
    }
}
