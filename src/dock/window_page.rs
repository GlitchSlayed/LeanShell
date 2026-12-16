//! Win32 placement and live labels for the dock's window picker.

use super::{PanelEdge, State, logic};
pub(super) use leanshell_core::dock::window_page::WindowPage;
use windows::Win32::Foundation::LPARAM;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::UI::WindowsAndMessaging::{HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos};

impl State {
    fn sync_window_labels(&mut self, slot: usize) -> Option<bool> {
        let item = self.items.get(slot.checked_sub(1)? + self.scroll)?;
        self.windows_page.refresh(|target| {
            let window = item.windows.iter().find(|window| window.hwnd == target)?;
            Some(match window.title.trim() {
                "" => item.app.name.as_str(),
                title => title,
            })
        })
    }

    /// Refresh only visible labels, without replacing the original click order.
    pub(super) fn refresh_window_titles(&mut self) {
        let Some(slot) = self.windows_slot.filter(|_| !self.windows_page.rows.is_empty()) else {
            return;
        };
        match self.sync_window_labels(slot) {
            Some(true) => self.layout_windows(slot),
            Some(false) => {}
            None => self.hide_windows(),
        }
    }

    /// Measures and places the current page after a title or page change.
    pub(super) fn layout_windows(&mut self, slot: usize) {
        let scale = self.dpi as f32 / 96.0;
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: the dock is live and info has the initialized size expected by Win32.
        if !unsafe { GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST), &mut info) }.as_bool() {
            self.hide_windows();
            return;
        }
        let anchor = self.item_rect(slot);
        let gap = (6.0 * scale).round() as i32;
        let edge = self.effective_edge();
        let available = match edge {
            PanelEdge::Top => info.rcWork.bottom - gap - (anchor.bottom + gap),
            PanelEdge::Bottom => anchor.top - gap - (info.rcWork.top + gap),
            PanelEdge::Left | PanelEdge::Right => (info.rcWork.bottom - info.rcWork.top) - 2 * gap,
        };
        let capacity = logic::window_list_rows(available, scale, logic::LIST_PAD.1);
        if capacity == 0 {
            self.hide_windows();
            return;
        }
        self.windows_page.fit(capacity);
        if self.sync_window_labels(slot).is_none() || self.windows_page.rows.is_empty() {
            self.hide_windows();
            return;
        }
        let Ok((width, height)) = self.windows_renderer.measure_windows(&self.windows_page.rows) else {
            self.hide_windows();
            return;
        };
        let (width, height) = ((width * scale).ceil() as i32, (height * scale).ceil() as i32);
        let (x, y) = match edge {
            PanelEdge::Top => (
                ((anchor.left + anchor.right - width) / 2)
                    .min(info.rcWork.right - gap - width)
                    .max(info.rcWork.left + gap),
                anchor.bottom + gap,
            ),
            PanelEdge::Bottom => (
                ((anchor.left + anchor.right - width) / 2)
                    .min(info.rcWork.right - gap - width)
                    .max(info.rcWork.left + gap),
                anchor.top - gap - height,
            ),
            PanelEdge::Left => (
                anchor.right + gap,
                ((anchor.top + anchor.bottom - height) / 2)
                    .min(info.rcWork.bottom - gap - height)
                    .max(info.rcWork.top + gap),
            ),
            PanelEdge::Right => (
                anchor.left - gap - width,
                ((anchor.top + anchor.bottom - height) / 2)
                    .min(info.rcWork.bottom - gap - height)
                    .max(info.rcWork.top + gap),
            ),
        };
        self.hide_tip();
        self.windows_hover = self.windows_hover.filter(|&row| row < self.windows_page.rows.len());
        // SAFETY: this thread owns the non-activating window list and positions it in physical pixels.
        unsafe {
            let _ = SetWindowPos(
                self.windows,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(Some(self.windows), None, false);
        }
    }

    /// The row of the window list under a popup pointer position.
    pub(super) fn windows_hit(&self, lp: LPARAM) -> Option<usize> {
        let scale = self.dpi as f32 / 96.0;
        let y = ((lp.0 >> 16) as i16) as f32 / scale;
        self.windows_page.hit(y)
    }
}
