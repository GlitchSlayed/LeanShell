//! Win32 placement and live labels for the dock's window picker.

use super::State;
pub(super) use leanshell_core::dock::window_page::WindowPage;
use leanshell_core::{WmRect, dock::window_page::WindowBounds};
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos,
};

impl State {
    fn sync_window_labels(&mut self, slot: usize) -> Option<bool> {
        let item = self.items.get(slot.checked_sub(1)? + self.scroll)?;
        self.windows_page.refresh(|target| {
            let window = item.windows.iter().find(|window| window.id.hwnd == target)?;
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
        let rect = |r: RECT| WmRect::new(r.left, r.top, r.right, r.bottom);
        let bounds = WindowBounds::new(
            rect(info.rcWork),
            rect(self.item_rect(slot)),
            self.effective_edge(),
            scale,
        );
        let capacity = bounds.capacity();
        if capacity == 0 {
            self.hide_windows();
            return;
        }
        self.windows_page.fit(capacity);
        if self.sync_window_labels(slot).is_none() || self.windows_page.rows.is_empty() {
            self.hide_windows();
            return;
        }
        // Paged lists have fixed width. Skip one DirectWrite layout per
        // row on every page turn and visible-title refresh.
        let text_width = if self.windows_page.paged() {
            0.0
        } else if let Ok(width) = self.windows_renderer.measure_window_text(&self.windows_page.rows) {
            width
        } else {
            self.hide_windows();
            return;
        };
        let Some(rect) = bounds.place(&self.windows_page, text_width) else {
            self.hide_windows();
            return;
        };
        self.hide_tip();
        self.windows_hover = self.windows_hover.filter(|&row| row < self.windows_page.rows.len());
        // SAFETY: this thread owns the non-activating window list and positions it in physical pixels.
        unsafe {
            if SetWindowPos(
                self.windows,
                Some(HWND_TOPMOST),
                rect.left,
                rect.top,
                rect.width(),
                rect.height(),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            .is_err()
            {
                self.hide_windows();
                return;
            }
            let _ = InvalidateRect(Some(self.windows), None, false);
        }
    }

    /// The row of the window list under a popup pointer position.
    pub(super) fn windows_hit(&self, lp: LPARAM) -> Option<usize> {
        let scale = self.dpi as f32 / 96.0;
        let mut client = RECT::default();
        // SAFETY: The current popup supplies its client bounds to writable stack storage.
        unsafe { GetClientRect(self.windows, &mut client) }.ok()?;
        let x = (lp.0 as i16) as f32 / scale;
        let y = ((lp.0 >> 16) as i16) as f32 / scale;
        self.windows_page.hit(x, y, client.right as f32 / scale)
    }
}
