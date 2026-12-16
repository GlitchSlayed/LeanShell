//! Interactive, process-local sample launcher. Never initialize app::run, the shell
//! CLI, the instance broker, an indexer, or a command worker from this module.

use std::cell::RefCell;
use std::collections::HashMap;

use leanshell_core::calendar::{Change, Cursor, Date};
use leanshell_core::preview::{Catalogue, ROWS};
use leanshell_render::{Rect, calendar};
use windows::Win32::Foundation::{E_FAIL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, Result, w};

use crate::editor::Editor;
use crate::render::{Frame, Renderer, SurfaceFrame, layout};
use crate::search::{Action, Kind, ResultItem};
use crate::surface::{Input, Widget, calendar_key};
use crate::theme::Palette;
use crate::util::utf16_offset;

struct Preview {
    renderer: Renderer,
    catalogue: Catalogue,
    editor: Editor,
    results: Vec<ResultItem>,
    selected: usize,
    dark: bool,
    calendar: Option<SampleCalendar>,
}

/// Exercise the real grid without opening the surface library or starting
/// its providers. Today and the clock are deliberately fixed sample data.
struct SampleCalendar {
    cursor: Cursor,
    widget: Widget,
    bounds: Rect,
}

impl SampleCalendar {
    fn sample() -> Option<Self> {
        let cursor = Cursor::default();
        let view = cursor.view(Date::new(2028, 2, 29)?, 1, true);
        Some(Self {
            cursor,
            widget: Widget::calendar("Sample calendar", view, "12:34".into()),
            bounds: Rect::new(0.0, 0.0, layout::surface_width(), calendar::height(view)),
        })
    }

    fn frame(&self) -> SurfaceFrame<'_> {
        SurfaceFrame {
            widgets: std::slice::from_ref(&self.widget),
            rects: std::slice::from_ref(&self.bounds),
            focus: 0,
            stop: 0,
            scroll: 0.0,
            rows: ROWS,
        }
    }

    fn navigate(&mut self, msg: u32, wp: WPARAM, lp: LPARAM, dpi: u32) -> bool {
        let Input::Calendar { view, .. } = self.widget.input else {
            return false;
        };
        let change = match msg {
            WM_KEYDOWN => match VIRTUAL_KEY(wp.0 as u16) {
                VK_RETURN if lp.0 & (1 << 30) == 0 => Some(Change::Toggle),
                key => calendar_key(key),
            },
            WM_LBUTTONDOWN => {
                let scale = 96.0 / dpi.max(1) as f32;
                let (ox, oy) = layout::surface_origin(false);
                let x = lp.0 as i16 as f32 * scale - ox;
                let y = (lp.0 >> 16) as i16 as f32 * scale - oy;
                calendar::hit(&self.bounds, view, x, y)
            }
            _ => None,
        };
        let Some(change) = change else { return false };
        self.cursor.apply(view, change);
        let next = self.cursor.view(view.today, view.first_weekday, true);
        if next == view {
            return false;
        }
        self.bounds.h = calendar::height(next);
        self.widget = Widget::calendar("Sample calendar", next, "12:34".into());
        true
    }
}

impl Preview {
    fn new() -> Result<Self> {
        let mut view = Self {
            renderer: Renderer::new()?,
            catalogue: Catalogue::default(),
            editor: Editor::default(),
            results: Vec::with_capacity(ROWS),
            selected: 0,
            dark: true,
            calendar: None,
        };
        view.refresh();
        Ok(view)
    }

    fn refresh(&mut self) {
        self.selected = 0;
        self.results.clear();
        // At most six inert rows, rebuilt only when the example query changes.
        for row in self.catalogue.rows(self.editor.text()) {
            let kind = if row.calculation { Kind::Calc } else { Kind::App };
            let mut item = ResultItem::new(kind, row.title, row.subtitle, Action::None).verb("Theme");
            item.highlights = row.highlights;
            self.results.push(item);
        }
    }

    fn paint(&mut self, hwnd: HWND) -> Result<()> {
        let showing_calendar = self.calendar.is_some();
        let text = if showing_calendar { "" } else { self.editor.text() };
        let frame = Frame {
            palette: &Palette::new(self.dark, false),
            text,
            caret: if showing_calendar {
                0
            } else {
                utf16_offset(text, self.editor.caret())
            },
            anchor: if showing_calendar {
                0
            } else {
                utf16_offset(text, self.editor.anchor())
            },
            caret_visible: !showing_calendar,
            placeholder: if showing_calendar {
                "Sample date · F2 returns to search"
            } else {
                "Try vsc, café or 2+2"
            },
            chip: Some(if showing_calendar { "Calendar" } else { "Preview" }),
            results: if showing_calendar { &[] } else { &self.results },
            selected: self.selected,
            scroll: 0,
            rows: self.results.len(),
            icons: &HashMap::new(),
            surface: self.calendar.as_ref().map(SampleCalendar::frame),
            bottom: false,
            opacity: 1.0,
            dock_opacity: 0.0,
            shared: false,
            radius: 0.0,
            content_size: None,
        };
        self.renderer.draw(hwnd, &frame, |_| Ok(()))
    }

    fn input(&mut self, msg: u32, wp: WPARAM, lp: LPARAM, dpi: u32) -> bool {
        if msg == WM_KEYDOWN && lp.0 & (1 << 30) == 0 {
            match VIRTUAL_KEY(wp.0 as u16) {
                VK_F2 => {
                    self.editor.cancel_pending_utf16();
                    if self.calendar.take().is_none() {
                        self.calendar = SampleCalendar::sample();
                    }
                    return true;
                }
                VK_TAB => {
                    self.dark = !self.dark;
                    return true;
                }
                _ => {}
            }
        }
        if let Some(calendar) = &mut self.calendar {
            return calendar.navigate(msg, wp, lp, dpi);
        }
        match msg {
            WM_CHAR => {
                if !self.editor.push_utf16_bounded(wp.0 as u16, 256) {
                    return false;
                }
                self.refresh();
            }
            WM_KEYDOWN => {
                // SAFETY: Read modifier state for this window's current message,
                // not global shortcuts or clipboard contents.
                let (ctrl, shift) = unsafe {
                    (
                        GetKeyState(VK_CONTROL.0.into()) < 0 && GetKeyState(VK_MENU.0.into()) >= 0,
                        GetKeyState(VK_SHIFT.0.into()) < 0,
                    )
                };
                match VIRTUAL_KEY(wp.0 as u16) {
                    VK_UP => self.selected = self.selected.saturating_sub(1),
                    VK_DOWN => self.selected = (self.selected + 1).min(self.results.len().saturating_sub(1)),
                    VK_A if ctrl => self.editor.select_all(),
                    VK_LEFT => self.editor.left(ctrl, shift),
                    VK_RIGHT => self.editor.right(ctrl, shift),
                    VK_HOME => self.editor.home(shift),
                    VK_END => self.editor.end(shift),
                    VK_BACK if self.editor.backspace(ctrl) => self.refresh(),
                    VK_DELETE if self.editor.delete(ctrl) => self.refresh(),
                    VK_RETURN if lp.0 & (1 << 30) == 0 => self.dark = !self.dark,
                    _ => return false,
                }
            }
            WM_LBUTTONDOWN => {
                let y = (lp.0 >> 16) as i16 as f32 * 96.0 / dpi as f32;
                let Some(row) = layout::row_at(y, self.results.len(), layout::height(ROWS), false) else {
                    return false;
                };
                self.selected = row;
            }
            _ => return false,
        }
        true
    }
}

// A single UI thread owns the renderer. Never hand Rust pointers to the window
// manager or borrow mutable state across a nested message dispatch.
thread_local! {
    static VIEW: RefCell<Option<Preview>> = const { RefCell::new(None) };
}

fn with_view(f: impl FnOnce(&mut Preview)) {
    VIEW.with(|slot| {
        if let Ok(mut view) = slot.try_borrow_mut()
            && let Some(view) = view.as_mut()
        {
            f(view);
        }
    });
}

fn style() -> WINDOW_STYLE {
    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
}

fn resize(hwnd: HWND, dpi: u32) -> Result<()> {
    let scale = dpi as f32 / 96.0;
    let width = (layout::WIDTH * scale).round() as i32;
    let height = (layout::height(ROWS) * scale).round() as i32;
    let mut rect = RECT {
        right: width,
        bottom: height,
        ..Default::default()
    };
    // SAFETY: hwnd is the preview's own window on this thread; rect is live for the call.
    unsafe {
        AdjustWindowRectExForDpi(&mut rect, style(), false, WINDOW_EX_STYLE::default(), dpi)?;
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )?;
    }
    with_view(|view| {
        view.renderer.set_dpi(dpi);
        view.renderer.resize(width as u32, height as u32);
    });
    // SAFETY: Only invalidate this preview after the render target is resized.
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    Ok(())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: Win32 calls this procedure on the thread owning the preview window.
    // No raw pointer from a message is followed. Paint calls are paired below.
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                with_view(|view| {
                    if view.paint(hwnd).is_err() {
                        PostQuitMessage(1);
                    }
                });
                let _ = EndPaint(hwnd, &ps);
            }
            WM_DPICHANGED => {
                if resize(hwnd, GetDpiForWindow(hwnd).max(1)).is_err() {
                    PostQuitMessage(1);
                }
            }
            WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => {
                let _ = DestroyWindow(hwnd);
            }
            WM_KEYDOWN | WM_CHAR | WM_LBUTTONDOWN => {
                let dpi = GetDpiForWindow(hwnd).max(1);
                with_view(|view| {
                    if view.input(msg, wp, lp, dpi) {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                });
            }
            WM_KILLFOCUS => with_view(|view| view.editor.cancel_pending_utf16()),
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    LRESULT(0)
}

struct PreviewWindow(HWND);

impl Drop for PreviewWindow {
    fn drop(&mut self) {
        // SAFETY: Created by run on this thread; ordinary close may have destroyed it already.
        unsafe {
            if IsWindow(Some(self.0)).as_bool() {
                let _ = DestroyWindow(self.0);
            }
        }
        VIEW.with(|slot| *slot.borrow_mut() = None);
    }
}

pub fn run() -> Result<()> {
    // SAFETY: This process is dedicated to preview. Class registration is private
    // to this process, handles are borrowed from Windows, and no shell window,
    // global hotkey, taskbar, service, clipboard or startup state is touched.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let view = Preview::new()?;
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: w!("LeanShell.SamplePreview"),
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(Error::from_thread());
        }
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class.lpszClassName,
            w!("LeanShell Preview · F2 calendar · Tab theme · Esc closes"),
            style(),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        let _window = PreviewWindow(hwnd);
        VIEW.with(|slot| *slot.borrow_mut() = Some(view));
        resize(hwnd, GetDpiForWindow(hwnd).max(1))?;
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, None, 0, 0).0 {
                -1 => return Err(Error::from_thread()),
                0 if msg.wParam.0 == 0 => return Ok(()),
                0 => return Err(Error::new(E_FAIL, "Preview could not draw the launcher.")),
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_is_inert_and_keeps_its_own_fixed_today() {
        let mut sample = SampleCalendar::sample().expect("sample leap day");
        let view = |sample: &SampleCalendar| {
            let frame = sample.frame();
            assert_eq!(frame.widgets.len(), 1);
            assert_eq!(frame.widgets[0].activate(0), None);
            assert!(frame.rects[0].h <= layout::ROW_H * frame.rows as f32);
            let Input::Calendar { view, time } = &frame.widgets[0].input else {
                panic!("only the calendar is available")
            };
            assert_eq!(time, "12:34");
            *view
        };
        let initial = view(&sample);
        assert_eq!(Some(initial.today), Date::new(2028, 2, 29));
        assert!(sample.navigate(WM_KEYDOWN, WPARAM(VK_RIGHT.0.into()), LPARAM(0), 96));
        assert_eq!(Some(view(&sample).selected), Date::new(2028, 3, 1));
        assert!(sample.navigate(WM_KEYDOWN, WPARAM(VK_HOME.0.into()), LPARAM(0), 96));
        assert_eq!(view(&sample), initial);
        assert!(sample.navigate(WM_KEYDOWN, WPARAM(VK_RETURN.0.into()), LPARAM(0), 96));
        assert!(!view(&sample).expanded);
        assert!(!sample.navigate(WM_KEYDOWN, WPARAM(VK_RETURN.0.into()), LPARAM(1 << 30), 96));
        assert!(!sample.navigate(WM_CHAR, WPARAM(65), LPARAM(0), 96));
        assert!(!sample.navigate(WM_LBUTTONDOWN, WPARAM(0), LPARAM(0), 192));
        assert!(!view(&sample).expanded);
    }
}
