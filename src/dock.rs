//! Independent, nonactivating app dock on the message-loop thread.

#[path = "dock/artwork.rs"]
mod artwork;
#[path = "dock/desktops.rs"]
pub mod desktops;
#[path = "dock/jump_lists.rs"]
mod jump_lists;
#[path = "dock/logic.rs"]
mod logic;
#[path = "dock/pins.rs"]
mod pins;
#[path = "dock/render.rs"]
mod render;
#[path = "dock/space.rs"]
pub mod space;

#[path = "dock/status.rs"]
mod status;
#[path = "dock/tray.rs"]
mod tray;
#[path = "dock/tray_page.rs"]
mod tray_page;
#[path = "dock/window_page.rs"]
mod window_page;

/// Reserved height in DIPs at the default app icon size.
pub const DEFAULT_RESERVED_HEIGHT: f32 = logic::HEIGHT + 2.0 * logic::MARGIN;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{
    CoTaskMemFree,
    StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, GetKeyState, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
    VK_LBUTTON, VK_NEXT, VK_PRIOR, VK_RBUTTON, VK_SHIFT,
};
use windows::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_INPUTSINK, RIDEV_REMOVE, RegisterRawInputDevices};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, GUID, PCWSTR, Result, w};

use crate::commands::open_windows::{self, Window};
use crate::config::{Backdrop, DisplayMode, PanelAlign, PanelEdge, WindowListMode};
use crate::indexer::{AppEntry, IconPixels};
use crate::messages::{
    WM_ARTWORK, WM_CLOSE_FLYOUT, WM_DOCK_STATUS, WM_EXPLORER_REAP_CHECK, WM_FOREGROUND_CHANGED, WM_REFRESH,
    WM_TRAY_CHANGED, WM_WM_ACTION,
};
pub use crate::messages::{WM_SHOW_LAUNCHER, WM_SHOW_NOW};
use crate::theme::{Palette, Tint};
use crate::tray_host::{self, Action, TrayHost};
/// Shows a notification icon's tooltip after a short hover.
const TIP_TIMER: usize = 104;
const TIP_MS: u32 = 450;
/// Tooltips wrap past this width, in DIPs.
const TIP_MAX: f32 = 320.0;
/// Lists an app's windows after the same hover, and hides it once the pointer
/// has left both the list and the dock.
const WINDOWS_TIMER: usize = 107;
const WINDOWS_HIDE_TIMER: usize = 108;
const WINDOWS_HIDE_MS: u32 = 220;
const REFRESH_TIMER: usize = 101;
/// Watches the pointer for the bottom edge while the dock is hidden, and
/// for leaving while it shows.
const POLL_TIMER: usize = 102;
const POLL_MS: u32 = 100;
/// Polls faster while the pointer moves in the lower part of a screen and the
/// dock is hidden, so the dock starts to slide in soon after the pointer
/// reaches the edge.
const NEAR_POLL_MS: u32 = 15;
/// Fast polls without pointer movement before the dock goes back to the slow
/// poll. Windows then wakes it on the next movement (`WM_INPUT`), so a
/// resting pointer costs what it does far from the edge.
const STILL_POLLS: u8 = 4;
/// Polls the pointer may spend away from the dock before it hides.
const HIDE_AFTER: u8 = 5;
/// Steps the slide-in animation.
const SLIDE_TIMER: usize = 103;
const SLIDE_MS: f32 = 180.0;
const HOVER_TIMER: usize = 105;
const HOVER_MS: f32 = 110.0;
/// Hides the desktop pill after a scroll.
const DESKTOP_TIMER: usize = 106;
/// Fires as each minute starts, for the clock.
const CLOCK_TIMER: usize = 109;
/// Hides the hardware Volume/Mute Direct2D OSD pill after a brief delay.
const VOLUME_OSD_TIMER: usize = 110;
const VOLUME_OSD_MS: u32 = 1400;
/// A dock that stays visible and isn't in use checks for fullscreen apps at
/// this rate; its clock, volume and battery update from events.
const QUIET_POLL_MS: u32 = 500;
const DESKTOP_PILL_MS: u32 = 1100;
/// Wheel input right after a switch is the same flick, not another request.
const DESKTOP_PAUSE: Duration = Duration::from_millis(300);
thread_local! { static EVENT_TARGET: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) }; }

/// Fires [`CLOCK_TIMER`] just after the next minute starts.
fn arm_clock(hwnd: HWND) {
    // SAFETY: GetLocalTime reads system local time and SetTimer arms a timer on `hwnd`.
    unsafe {
        let now = windows::Win32::System::SystemInformation::GetLocalTime();
        let into_minute = u32::from(now.wSecond) * 1000 + u32::from(now.wMilliseconds);
        SetTimer(Some(hwnd), CLOCK_TIMER, 60_000 - into_minute.min(59_999) + 20, None);
    }
}

/// Where the dock shows: `dock_screen` in the config.
#[derive(Clone, Debug, PartialEq)]
enum ScreenChoice {
    /// The screen whose bottom edge the pointer touches. A dock that stays
    /// visible uses the main screen.
    Pointer,
    Main,
    /// A screen by its [`crate::screens::Screen::id`]. The main screen stands
    /// in while it isn't connected.
    Named(String),
}

impl ScreenChoice {
    fn parse(value: &str) -> Self {
        match value.trim() {
            "" | crate::screens::POINTER => Self::Pointer,
            crate::screens::MAIN => Self::Main,
            id => Self::Named(id.to_owned()),
        }
    }
}

/// The screen the dock stays on, and whether the user chose it, for the
/// launcher and for the threads that keep its space.
static SCREEN: Mutex<(Option<RECT>, bool)> = Mutex::new((None, false));

/// The bounds of the screen the dock stays on, or `None` while it follows
/// the pointer.
pub fn fixed_screen() -> Option<RECT> {
    SCREEN.lock().map_or(None, |screen| screen.0)
}

/// The screen the user chose for the dock, if they chose one.
pub fn chosen_screen() -> Option<RECT> {
    SCREEN.lock().map_or(None, |screen| screen.0.filter(|_| screen.1))
}

struct Item {
    app: AppEntry,
    windows: Vec<Window>,
}

struct State {
    hwnd: HWND,
    owner: HWND,
    display_mode: DisplayMode,
    panel_edge: PanelEdge,
    panel_align: PanelAlign,
    apps: Arc<leanshell_core::app_lookup::AppLookup>,
    icons: HashMap<String, Arc<IconPixels>>,
    artwork: artwork::Artwork,
    items: Vec<Item>,
    pinned: Vec<AppEntry>,
    palette: Palette,
    backdrop: Backdrop,
    dark: bool,
    /// The user's dock color, kept so system theme changes reapply it.
    tint: Option<Tint>,
    window_list_mode: WindowListMode,
    app_icon_size: f32,
    renderer: render::Renderer,
    dpi: u32,
    hover: Option<usize>,
    jump_items: Vec<jump_lists::Item>,
    visible: bool,
    fullscreen: bool,
    scheduled: bool,
    scroll: usize,
    capacity: usize,
    status: status::Status,
    hover_part: Option<logic::Part>,
    /// The pointer touched the bottom edge, so the dock slid in.
    revealed: bool,
    away: u8,
    /// The poll timer's current interval.
    poll_ms: u32,
    /// The pointer at the last poll, and how many fast polls in a row found it
    /// there.
    last_cursor: POINT,
    still_polls: u8,
    /// Separate from idle polling: valid only since the last eligible poll.
    edge_previous: Option<(POINT, Instant)>,
    /// Where the pointer revealed the dock: it stays on that screen while it
    /// shows, even if the pointer carries on to the screen below.
    reveal_at: Option<POINT>,
    /// Where the dock shows, from `dock_screen`.
    screen: ScreenChoice,
    /// The bounds of the screen the dock stays on, or `None` while it follows
    /// the pointer.
    fixed: Option<RECT>,
    /// Consumed crossing, retained while the pointer rests at this shared edge.
    edge_held: Option<(RECT, std::ops::Range<i32>)>,
    /// Windows reports the next pointer movement, while the pointer rests in
    /// the lower part of a screen and the dock is hidden.
    listening: bool,
    /// Stays revealed regardless of the pointer, for the demo's screenshots,
    /// optionally at another DPI than the monitor's.
    held: bool,
    /// Whether the dock hides until the pointer touches a bottom edge. When
    /// false it stays on the primary screen.
    autohide: bool,
    show_search: bool,
    /// Visibility for this placement; never changes the configured preference.
    search_visible: bool,
    suspended: bool,
    frame_paced: bool,
    held_dpi: Option<u32>,
    /// Where the window rests, in physical pixels, and when it began sliding there.
    top: i32,
    slide: Option<Instant>,
    slide_from: f32,
    slide_to: f32,
    hover_levels: Vec<f32>,
    hover_tick: Option<Instant>,
    /// Wheel delta over the volume not yet spent on a whole percent.
    wheel: i32,
    /// Wheel travel toward the next desktop switch, and when the last one happened.
    desktop_travel: i32,
    desktop_switched: Option<Instant>,
    /// The desktops the pill above the dock shows, while it shows.
    desktop_pill: Option<desktops::Desktops>,
    /// The Volume/Mute OSD pill shown on `tip`, while visible.
    volume_pill: Option<(u32, bool)>,
    /// The dock's left edge on screen, in physical pixels.
    left: i32,
    width: i32,
    height: i32,
    surface_rect: Option<RECT>,
    /// Hosts the notification area while the taskbar is hidden.
    tray_host: Option<TrayHost>,
    tray: Vec<tray::Shown>,
    /// Indices into `tray` of the icons shown in the dock itself.
    inline: Vec<usize>,
    inline_limit: usize,
    /// Indices into `tray` of the icons left for the flyout, in cell order.
    hidden: Vec<usize>,
    /// Lists the notification icons missing from the dock above the chevron.
    flyout: HWND,
    flyout_open: bool,
    flyout_hover: Option<usize>,
    flyout_grid: tray_page::Grid,
    flyout_renderer: render::Renderer,
    tip: HWND,
    tip_renderer: render::Renderer,
    /// What the pointer rests on, and the text the tooltip shows for it.
    tip_target: Option<tray::Tip>,
    tip_text: String,
    /// The window list above the hovered app icon: which slot it belongs to,
    /// its rows and their windows, and the row under the pointer.
    windows: HWND,
    windows_renderer: render::Renderer,
    windows_slot: Option<usize>,
    windows_page: window_page::WindowPage,
    windows_hover: Option<usize>,
    /// The last click on a notification icon, to tell double clicks.
    tray_click: Option<(tray_host::Key, Instant)>,
    /// The demo's flyout and its hovered icon, applied as icons arrive.
    held_flyout: Option<Option<usize>>,
}

/// Own on the launcher's message-loop thread. Never borrows Launcher from its wndproc.
pub struct Dock {
    hwnd: HWND,
    shared: bool,
    state: Box<RefCell<State>>,
    hooks: Vec<HWINEVENTHOOK>,
}

impl Dock {
    pub fn new(owner: HWND) -> Result<Self> {
        Self::create(owner, false)
    }

    pub fn on_surface(owner: HWND) -> Result<Self> {
        Self::create(owner, true)
    }

    fn create(owner: HWND, shared: bool) -> Result<Self> {
        // A new state starts following the pointer, so a previous dock's
        // screen must not outlive it.
        if let Ok(mut screen) = SCREEN.lock() {
            *screen = (None, false);
        }
        if EVENT_TARGET.with(|target| !target.get().is_invalid()) {
            return Err(Error::new(E_FAIL, "A dock already exists on this thread"));
        }
        let mut state = Box::new(RefCell::new(State {
            hwnd: HWND::default(),
            owner,
            display_mode: DisplayMode::Dock,
            panel_edge: PanelEdge::Bottom,
            panel_align: PanelAlign::Center,
            apps: Arc::default(),
            icons: HashMap::new(),
            artwork: artwork::Artwork::default(),
            items: Vec::new(),
            pinned: load_pins(),
            palette: Palette::new(true, true),
            backdrop: Backdrop::Acrylic,
            dark: true,
            tint: None,
            window_list_mode: WindowListMode::default(),
            app_icon_size: logic::DEFAULT_APP_ICON_SIZE,
            renderer: render::Renderer::new()?,
            dpi: 96,
            hover: None,
            jump_items: Vec::new(),
            visible: false,
            fullscreen: false,
            scheduled: false,
            scroll: 0,
            capacity: usize::MAX,
            status: status::read(),
            hover_part: None,
            revealed: false,
            away: 0,
            poll_ms: POLL_MS,
            last_cursor: POINT::default(),
            still_polls: 0,
            edge_previous: None,
            reveal_at: None,
            screen: ScreenChoice::Pointer,
            fixed: None,
            edge_held: None,
            listening: false,
            held: false,
            autohide: true,
            show_search: true,
            search_visible: true,
            suspended: false,
            frame_paced: false,
            held_dpi: None,
            top: 0,
            slide: None,
            slide_from: 0.0,
            slide_to: 0.0,
            hover_levels: Vec::new(),
            hover_tick: None,
            wheel: 0,
            desktop_travel: 0,
            desktop_switched: None,
            desktop_pill: None,
            volume_pill: None,
            left: 0,
            width: 0,
            height: 0,
            surface_rect: None,
            tray_host: None,
            tray: Vec::new(),
            inline: Vec::new(),
            inline_limit: logic::MAX_INLINE,
            hidden: Vec::new(),
            flyout: HWND::default(),
            flyout_open: false,
            flyout_hover: None,
            flyout_grid: tray_page::Grid::default(),
            flyout_renderer: render::Renderer::new()?,
            tip: HWND::default(),
            tip_renderer: render::Renderer::new()?,
            tip_target: None,
            tip_text: String::new(),
            windows: HWND::default(),
            windows_renderer: render::Renderer::new()?,
            windows_slot: None,
            windows_page: window_page::WindowPage::default(),
            windows_hover: None,
            tray_click: None,
            held_flyout: None,
        }));
        let instance = unsafe { GetModuleHandleW(None)? };
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: w!("Wisp.Dock"),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&class) } == 0 && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS {
            return Err(Error::from_thread());
        }
        let hwnd = if shared {
            unsafe {
                SetWindowLongPtrW(owner, GWLP_USERDATA, (&raw mut *state) as isize);
            }
            owner
        } else {
            unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                    class.lpszClassName,
                    w!("LeanShell Dock"),
                    WS_POPUP | WS_CAPTION,
                    0,
                    0,
                    64,
                    44,
                    None,
                    None,
                    Some(instance.into()),
                    Some((&raw mut *state).cast()),
                )?
            }
        };
        state.borrow_mut().hwnd = hwnd;
        let mut dock = Self {
            hwnd,
            shared,
            state,
            hooks: Vec::new(),
        };
        // The flyout and tooltips are owned by the dock, so they stay above it.
        let popup = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(popup_wndproc),
            hInstance: instance.into(),
            lpszClassName: w!("Wisp.DockPopup"),
            hCursor: class.hCursor,
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&popup) } == 0 && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS {
            return Err(Error::from_thread());
        }
        for (style, title) in [
            // The flyout takes focus, for Esc and closing on a click elsewhere.
            (WS_EX_TOOLWINDOW | WS_EX_TOPMOST, w!("Notification area")),
            (
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                w!("LeanShell Dock tooltip"),
            ),
            // The window list takes clicks, but not the focus.
            (
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                w!("LeanShell Dock windows"),
            ),
        ] {
            let window = unsafe {
                CreateWindowExW(
                    style,
                    popup.lpszClassName,
                    title,
                    WS_POPUP | WS_CAPTION,
                    0,
                    0,
                    1,
                    1,
                    Some(hwnd),
                    None,
                    Some(instance.into()),
                    Some((&raw mut *dock.state).cast()),
                )?
            };
            let mut s = dock.state.borrow_mut();
            if s.flyout.is_invalid() {
                s.flyout = window;
            } else if s.tip.is_invalid() {
                s.tip = window;
            } else {
                s.windows = window;
            }
        }
        EVENT_TARGET.with(|target| target.set(hwnd));
        crate::commands::audio::notify_level_changes(hwnd, WM_DOCK_STATUS);
        arm_clock(hwnd);
        for (first, last) in [
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            // Windows on other desktops are cloaked, so switching desktops changes the apps.
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ] {
            let hook = unsafe {
                SetWinEventHook(
                    first,
                    last,
                    None,
                    Some(window_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if hook.is_invalid() {
                return Err(Error::from_thread());
            }
            dock.hooks.push(hook);
        }
        dock.apply_theme(true, Backdrop::Acrylic, None);
        dock.refresh();
        Ok(dock)
    }

    pub fn draw_on(&mut self, rt: &windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget) -> Result<()> {
        self.state.borrow_mut().paint(Some(rt))
    }

    pub fn shared(&self) -> bool {
        self.shared
    }

    pub fn dispatch(&self, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe { wndproc(self.hwnd, msg, wp, lp) }
    }

    pub fn owns_message(msg: u32, wp: WPARAM) -> bool {
        msg == WM_TIMER && (REFRESH_TIMER..=VOLUME_OSD_TIMER).contains(&wp.0)
            || matches!(
                msg,
                WM_REFRESH | WM_FOREGROUND_CHANGED | WM_TRAY_CHANGED | WM_INPUT | WM_ARTWORK | WM_DOCK_STATUS
            )
    }

    pub fn show_volume_osd(&mut self, percent: u32, muted: bool) {
        self.state.borrow_mut().show_volume_osd(percent, muted);
    }

    pub fn mostly_visible(&self) -> bool {
        let s = self.state.borrow();
        unsafe { crate::morph::can_morph(IsWindowVisible(self.hwnd).as_bool(), s.slide_value()) }
    }

    pub fn pace_frames(&mut self) {
        self.state.borrow_mut().frame_paced = true;
    }

    pub fn set_display_mode(&mut self, mode: DisplayMode) {
        let mut s = self.state.borrow_mut();
        if s.display_mode != mode {
            s.display_mode = mode;
            s.close_flyout();
            s.hide_tip();
            s.hide_windows();
            s.place();
            unsafe {
                let _ = InvalidateRect(Some(s.hwnd), None, false);
            }
        }
    }

    pub fn set_panel_edge(&mut self, edge: PanelEdge) {
        let mut s = self.state.borrow_mut();
        if s.panel_edge != edge {
            s.panel_edge = edge;
            s.close_flyout();
            s.hide_tip();
            s.hide_windows();
            s.place();
            unsafe {
                let _ = InvalidateRect(Some(s.hwnd), None, false);
            }
        }
    }

    pub fn set_panel_align(&mut self, align: PanelAlign) {
        let mut s = self.state.borrow_mut();
        if s.panel_align != align {
            s.panel_align = align;
            s.close_flyout();
            s.hide_tip();
            s.hide_windows();
            s.place();
            unsafe {
                let _ = InvalidateRect(Some(s.hwnd), None, false);
            }
        }
    }

    /// Slides the dock in as the pointer would, and keeps it in, for captures.
    pub fn capture_reveal(&mut self) {
        let mut s = self.state.borrow_mut();
        s.held = true;
        s.reveal();
    }

    pub fn capture_slide(&mut self) {
        let mut s = self.state.borrow_mut();
        let to = if s.slide_to > 0.5 { 0.0 } else { 1.0 };
        s.revealed = to < 0.5;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        s.start_slide(to);
    }

    pub fn animating(&self) -> bool {
        let s = self.state.borrow();
        s.slide.is_some() || s.hover_tick.is_some()
    }

    pub fn frame(&mut self) {
        let mut s = self.state.borrow_mut();
        if s.slide.is_some() {
            s.step_slide();
        }
        if s.hover_tick.is_some() {
            s.step_hover();
        }
    }

    /// Pauses placement without hiding the shared surface.
    pub fn suspend(&mut self) -> RECT {
        let mut s = self.state.borrow_mut();
        s.close_flyout();
        s.hide_tip();
        s.hide_windows();
        let mut rect = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut rect);
            if !IsWindowVisible(self.hwnd).as_bool() {
                let height = rect.bottom - rect.top;
                let layout_scale = logic::layout_scale(s.app_icon_size);
                rect.top = s.top + height + (logic::margin(layout_scale) * s.dpi as f32 / 96.0).round() as i32;
                rect.bottom = rect.top + height;
            }
            let _ = KillTimer(Some(self.hwnd), POLL_TIMER);
        }
        s.listen(false);
        s.stop_slide();
        s.edge_previous = None;
        s.edge_held = None;
        s.reveal_at = None;
        s.suspended = true;
        rect
    }

    pub fn resume(&mut self) {
        let mut s = self.state.borrow_mut();
        s.suspended = false;
        s.surface_rect = None;
        s.revealed = true;
        s.visible = true;
        s.away = 0;
        s.stop_slide();
        s.refresh();
        s.start_poll(POLL_MS);
    }

    pub fn surface_rect(&mut self, rect: RECT) {
        let mut s = self.state.borrow_mut();
        s.surface_rect = Some(rect);
        s.publish_rects();
    }

    pub fn resting_rect(&self) -> RECT {
        let s = self.state.borrow();
        RECT {
            left: s.left,
            top: s.top,
            right: s.left + s.width,
            bottom: s.top + (logic::height(logic::layout_scale(s.app_icon_size)) * s.dpi as f32 / 96.0).round() as i32,
        }
    }

    /// A catalogue change can affect window grouping. An icon batch cannot.
    pub fn set_apps(
        &mut self,
        apps: &Arc<leanshell_core::app_lookup::AppLookup>,
        icons: &HashMap<String, Arc<IconPixels>>,
    ) {
        let mut s = self.state.borrow_mut();
        s.apps = Arc::clone(apps);
        let apps = apps.iter().filter_map(|app| icons.get_key_value(&app.id));
        let programs = icons.iter().filter(|(id, _)| id.starts_with("exe:"));
        leanshell_core::icons::update_fallbacks(&mut s.icons, apps.chain(programs), &[]);
        s.refresh();
    }

    /// Update just the fallback pixels. Don't enumerate windows or reposition
    /// the dock when an app or audio-session icon arrives.
    pub fn update_icons(&mut self, loaded: &[(String, Arc<IconPixels>)], retired: &[String]) {
        if loaded.is_empty() && retired.is_empty() {
            return;
        }
        let mut s = self.state.borrow_mut();
        s.artwork.retire(retired);
        let incoming = loaded.iter().map(|(id, pixels)| (id, pixels));
        if leanshell_core::icons::update_fallbacks(&mut s.icons, incoming, retired)
            && s.visible
            && !s.suspended
            && !s.fullscreen
            && (s.revealed || s.slide.is_some())
            && !s.hwnd.is_invalid()
        {
            // SAFETY: This is the live dock window and the rectangle is the full client area.
            unsafe {
                let _ = InvalidateRect(Some(s.hwnd), None, false);
            }
        }
    }

    pub fn reload_pins(&mut self) {
        let mut s = self.state.borrow_mut();
        s.pinned = load_pins();
        s.update_pins();
    }

    pub fn set_window_list_mode(&mut self, mode: WindowListMode) {
        let mut s = self.state.borrow_mut();
        s.window_list_mode = mode;
        s.hide_windows();
    }

    pub fn set_app_icon_size(&mut self, size: u32) {
        let size = (size as f32).clamp(logic::MIN_APP_ICON_SIZE, logic::MAX_APP_ICON_SIZE);
        let mut s = self.state.borrow_mut();
        if s.app_icon_size == size {
            return;
        }
        s.app_icon_size = size;
        s.place();
        unsafe {
            let _ = InvalidateRect(Some(s.hwnd), None, false);
        }
    }

    pub fn refresh(&mut self) {
        self.state.borrow_mut().refresh();
    }

    pub fn apply_theme(&mut self, dark: bool, backdrop: Backdrop, tint: Option<Tint>) {
        self.state.borrow_mut().apply_material(dark, backdrop, tint);
    }

    /// Shows or hides the search button, the first slot of the dock.
    pub fn set_show_search(&mut self, shown: bool) {
        let mut s = self.state.borrow_mut();
        if s.show_search == shown {
            return;
        }
        s.show_search = shown;
        s.hide_tip();
        s.hide_windows();
        s.hover = None;
        s.hover_part = None;
        s.place();
        // SAFETY: `s.hwnd` is a live window handle owned by `Dock`.
        unsafe {
            let _ = InvalidateRect(Some(s.hwnd), None, false);
        }
    }

    /// Chooses which screen the dock shows on (`"pointer"`, `"main"`, or display device path).
    pub fn set_screen(&mut self, value: &str) {
        let screen = ScreenChoice::parse(value);
        let mut s = self.state.borrow_mut();
        if s.screen == screen {
            return;
        }
        s.screen = screen;
        s.resolve_screen();
        s.away = 0;
        s.edge_previous = None;
        s.edge_held = None;
        s.reveal_at = None;
        s.place();
        // SAFETY: `s.hwnd` is a live window handle owned by `Dock`.
        unsafe {
            let _ = InvalidateRect(Some(s.hwnd), None, false);
        }
    }

    /// Hosts the notification area in the dock while `enabled`, which
    /// should follow the hidden taskbar. Failure leaves icons to Explorer.
    pub fn set_tray(&mut self, enabled: bool) {
        let mut s = self.state.borrow_mut();
        if enabled == s.tray_host.is_some() {
            return;
        }
        if enabled {
            match TrayHost::start(self.hwnd, WM_TRAY_CHANGED) {
                Ok(host) => s.tray_host = Some(host),
                Err(error) => {
                    eprintln!("Dock notification area: {error}");
                    return;
                }
            }
        } else {
            s.close_flyout();
            s.hide_tip();
            s.tray_host = None;
        }
        s.sync_tray();
    }

    /// Keeps notification icons reaching Wisp after Explorer shows its taskbar.
    pub fn outrank_tray(&self) {
        if let Some(host) = &self.state.borrow().tray_host {
            host.outrank();
        }
    }

    /// Lets the dock auto-hide: it appears when the pointer reaches the
    /// bottom edge of a screen.
    pub fn show(&mut self) {
        self.state.borrow_mut().suspended = false;
        let mut s = self.state.borrow_mut();
        s.visible = true;
        // A dock that stays visible comes back in place, without sliding.
        s.revealed = !s.autohide;
        s.surface_rect = None;
        s.stop_slide();
        s.start_poll(POLL_MS);
        s.refresh();
    }
    /// Reveals the dock for good, with a fixed hover, so screenshots can show it
    /// without moving the pointer.
    pub fn hold(&mut self, hover: Option<usize>, hover_part: Option<&str>, dpi: Option<u32>) {
        let mut s = self.state.borrow_mut();
        s.held = true;
        s.held_dpi = dpi;
        s.revealed = true;
        s.hover = hover;
        s.animate_hover();
        s.hover_part = match hover_part {
            Some("volume") => Some(logic::Part::Volume),
            Some("battery") => Some(logic::Part::Battery),
            Some("clock") => Some(logic::Part::Clock),
            Some("chevron") => Some(logic::Part::Chevron),
            Some(part) => part
                .strip_prefix("tray")
                .and_then(|i| i.parse().ok())
                .map(logic::Part::Tray),
            _ => None,
        };
        // "flyout" opens the flyout, "flyout2" also hovers its third icon.
        s.held_flyout = hover_part
            .and_then(|part| part.strip_prefix("flyout"))
            .map(|rest| rest.parse().ok());
        s.reveal();
        s.stop_slide();
        s.place();
        if hover_part == Some("desktops") {
            s.show_desktops(desktops::read());
        }
        s.sync_tray();
    }
    /// Keeps the dock visible on the chosen/main screen, or lets it auto-hide.
    pub fn set_autohide(&mut self, autohide: bool) {
        let mut s = self.state.borrow_mut();
        if s.autohide == autohide {
            return;
        }
        s.autohide = autohide;
        s.resolve_screen();
        if !autohide && s.visible && !s.suspended && !s.revealed {
            s.reveal();
        } else {
            // Move to the chosen screen, or start the hide countdown.
            s.away = 0;
            s.place();
        }
    }

    /// Whether the dock stays on screen instead of auto-hiding.
    pub fn stays_visible(&self) -> bool {
        !self.state.borrow().autohide
    }

    /// The room a dock that stays visible keeps at the bottom of the primary
    /// screen, in DIPs: its height and the margins above and below it.
    pub fn reserved_height(&self) -> f32 {
        let s = self.state.borrow();
        let scale = logic::layout_scale(s.app_icon_size);
        logic::height(scale) + 2.0 * logic::margin(scale)
    }

    /// Hides the dock until `show`, such as while the launcher is open.
    pub fn hide(&mut self) {
        let mut s = self.state.borrow_mut();
        s.close_flyout();
        s.hide_tip();
        s.hide_windows();
        s.visible = false;
        s.stop_slide();
        s.revealed = false;
        s.edge_previous = None;
        s.edge_held = None;
        s.reveal_at = None;
        s.listen(false);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), POLL_TIMER);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

impl Drop for Dock {
    fn drop(&mut self) {
        EVENT_TARGET.with(|target| target.set(HWND::default()));
        if let Ok(mut s) = self.state.try_borrow_mut() {
            s.listen(false);
        }
        unsafe {
            for hook in self.hooks.drain(..) {
                let _ = UnhookWinEvent(hook);
            }
            let _ = KillTimer(Some(self.hwnd), REFRESH_TIMER);
            let _ = KillTimer(Some(self.hwnd), POLL_TIMER);
            let _ = KillTimer(Some(self.hwnd), SLIDE_TIMER);
            let _ = KillTimer(Some(self.hwnd), TIP_TIMER);
            let _ = KillTimer(Some(self.hwnd), HOVER_TIMER);
            let _ = KillTimer(Some(self.hwnd), DESKTOP_TIMER);
            let _ = KillTimer(Some(self.hwnd), WINDOWS_TIMER);
            let _ = KillTimer(Some(self.hwnd), WINDOWS_HIDE_TIMER);
            let _ = KillTimer(Some(self.hwnd), CLOCK_TIMER);
            let _ = KillTimer(Some(self.hwnd), VOLUME_OSD_TIMER);
            // Remove the pointer before synchronous destruction can reenter the wndproc.
            let s = self.state.borrow();
            for hwnd in [s.flyout, s.tip, s.windows, self.hwnd] {
                if !hwnd.is_invalid() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
            }
            drop(s);
            // Destroys the owned flyout, tooltip and window list too.
            if self.shared {
                let _ = DestroyWindow(self.state.borrow().flyout);
                let _ = DestroyWindow(self.state.borrow().tip);
                let _ = DestroyWindow(self.state.borrow().windows);
            } else {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

impl State {
    fn paint(&mut self, rt: Option<&windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget>) -> Result<()> {
        let hwnd = self.hwnd;
        let parts = self.parts();
        let layout = self.app_layout();
        let State {
            renderer,
            items,
            icons,
            artwork,
            palette,
            dpi,
            hover,
            hover_levels,
            app_icon_size,
            capacity,
            scroll,
            status,
            hover_part,
            tray,
            inline,
            flyout_open,
            ..
        } = self;
        let frame = &render::Frame {
            layout,
            dpi: *dpi,
            palette,
            items,
            icons,
            artwork,
            hover: *hover,
            hover_levels,
            app_icon_size: *app_icon_size,
            layout_scale: logic::layout_scale(*app_icon_size),
            capacity: *capacity,
            scroll: *scroll,
            status,
            hover_part: *hover_part,
            parts: &parts,
            tray,
            inline,
            flyout_open: *flyout_open,
        };
        match rt {
            Some(rt) => renderer.draw_on(rt, frame),
            None => renderer.draw(hwnd, frame),
        }
    }

    fn apply_material(&mut self, dark: bool, backdrop: Backdrop, tint: Option<Tint>) {
        self.dark = dark;
        self.backdrop = backdrop;
        self.tint = tint;
        self.palette = crate::theme::apply_tinted_backdrop(self.hwnd, dark, backdrop, true, tint);
        // Popups over the dock (flyouts, tooltips, window lists) wear the same color.
        for hwnd in [self.flyout, self.tip, self.windows] {
            crate::theme::apply_tinted_backdrop(hwnd, dark, backdrop, true, tint);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }

    /// Works out the screen the dock stays on, after a setting or display
    /// change, and shares it with the launcher and dock space thread.
    fn resolve_screen(&mut self) {
        self.fixed = match &self.screen {
            ScreenChoice::Pointer if self.autohide => None,
            ScreenChoice::Named(id) => crate::screens::find(id)
                .map(|screen| screen.bounds)
                .or_else(crate::screens::main),
            _ => crate::screens::main(),
        };
        if let Ok(mut screen) = SCREEN.lock() {
            *screen = (self.fixed, self.screen != ScreenChoice::Pointer);
        }
    }

    fn refresh(&mut self) {
        if self.suspended {
            return;
        }
        // Other apps' windows change constantly. A hidden dock skips the window
        // scan and catches up in `reveal`.
        if self.visible && !self.revealed && self.slide.is_none() && !self.held {
            unsafe {
                if IsWindowVisible(self.hwnd).as_bool() {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
            }
            return;
        }
        let windows = open_windows::list();
        let mut items: Vec<Item> = Vec::new();
        for window in windows {
            let aumid = window_aumid(HWND(window.hwnd as _));
            let matched = logic::match_app(&self.pinned, &window.exe, aumid.as_deref())
                .or_else(|| self.apps.find(&window.exe, aumid.as_deref()));
            let id = matched
                .map(|app| app.id.as_str())
                .or_else(|| aumid.as_deref().filter(|value| !value.is_empty()))
                .unwrap_or(&window.exe);
            if id.is_empty() {
                continue;
            }
            if let Some(item) = items.iter_mut().find(|item| item.app.id.eq_ignore_ascii_case(id)) {
                item.windows.push(window);
            } else {
                // Clone the app metadata once per dock item, not once per window.
                let app = matched.cloned().unwrap_or_else(|| AppEntry {
                    name: open_windows::program_name(&window.exe).into(),
                    aliases: Vec::new(),
                    id: id.to_owned(),
                    path: (!window.exe.is_empty()).then(|| window.exe.clone()),
                });
                items.push(Item {
                    app,
                    windows: vec![window],
                });
            }
        }
        // A slot may now belong to another app, or contain different windows.
        let previous_items = std::mem::take(&mut self.items);
        let previous = self
            .windows_slot
            .and_then(|slot| slot.checked_sub(1))
            .and_then(|i| previous_items.get(i + self.scroll));
        self.items = logic::stable_order(&previous_items, items, |old, new| {
            old.app.id.eq_ignore_ascii_case(&new.app.id)
        });
        self.order_pins();
        if let Some(slot) = self.windows_slot
            && self.item_at(slot).is_none_or(|item| {
                !logic::show_window_list(self.window_list_mode, item.windows.len())
                    || previous.is_none_or(|prior| {
                        !prior.app.id.eq_ignore_ascii_case(&item.app.id)
                            || prior.app.name != item.app.name
                            || prior.windows.len() != item.windows.len()
                            || prior
                                .windows
                                .iter()
                                .any(|old| !item.windows.iter().any(|new| old.hwnd == new.hwnd))
                    })
            })
        {
            self.hide_windows();
        }
        drop(previous_items);
        self.place();
        if self.suspended {
            return;
        }
        self.fullscreen = fullscreen_foreground(self.hwnd);
        if !self.fullscreen {
            self.refresh_window_titles();
        }
        if self.fullscreen {
            self.hide_windows();
            self.stop_slide();
            self.revealed = false;
            self.edge_previous = None;
            self.edge_held = None;
            self.reveal_at = None;
        }
        unsafe {
            let _ = ShowWindow(
                self.hwnd,
                if self.visible && (self.revealed || self.slide.is_some()) && !self.fullscreen {
                    SW_SHOWNOACTIVATE
                } else {
                    SW_HIDE
                },
            );
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn order_pins(&mut self) {
        if self.pinned.is_empty() {
            self.items.retain(|item| !item.windows.is_empty());
            return;
        }
        let running = std::mem::take(&mut self.items)
            .into_iter()
            .filter(|item| !item.windows.is_empty())
            .collect();
        self.items = logic::pinned_first(
            self.pinned.iter().map(|pin| Item {
                app: AppEntry {
                    id: pin.id.clone(),
                    name: pin.name.clone(),
                    aliases: Vec::new(),
                    path: pin.path.clone(),
                },
                windows: Vec::new(),
            }),
            running,
            |a, b| a.app.id.eq_ignore_ascii_case(&b.app.id),
        );
    }

    fn update_pins(&mut self) {
        self.hide_windows();
        self.hide_tip();
        self.hover = None;
        self.order_pins();
        self.place();
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// True when the dock is currently oriented vertically — i.e. in Panel mode on a Left or Right
    /// edge. Dock mode always uses horizontal layout regardless of panel_edge, because the floating
    /// dock window is always placed at the bottom. Separating this from `panel_edge.is_vertical()`
    /// prevents an inconsistent state after a mode transition where the edge was left set to Left/Right
    /// but the mode was switched back to Dock.
    fn is_effective_vertical(&self) -> bool {
        self.display_mode == DisplayMode::Panel && self.panel_edge.is_vertical()
    }

    fn effective_edge(&self) -> PanelEdge {
        if self.display_mode == DisplayMode::Panel {
            self.panel_edge
        } else {
            PanelEdge::Bottom
        }
    }

    fn slot_budget(&self, span: i32, dpi: f32, scale: f32) -> (logic::SlotBudget, usize) {
        let fixed = self.status.parts(self.tray_host.as_ref().map(|_| 0));
        logic::SlotBudget {
            panel: self.display_mode == DisplayMode::Panel,
            show_search: self.show_search,
            has_divider: !self.pinned.is_empty() && self.items.len() > self.pinned.len(),
        }
        .fit(span, dpi, scale, &fixed)
    }

    fn app_layout(&self) -> logic::AppLayout {
        let is_vert = self.is_effective_vertical();
        let panel = if self.display_mode == DisplayMode::Panel {
            let scale = self.dpi as f32 / 96.0;
            let span = if is_vert { self.height } else { self.width };
            Some(logic::PanelSpan::new(
                span as f32 / scale,
                &self.parts(),
                logic::layout_scale(self.app_icon_size),
            ))
        } else {
            None
        };
        logic::AppLayout {
            count: self.count(),
            pinned: self.pinned.len().saturating_sub(self.scroll).min(self.count()),
            show_search: self.search_visible,
            panel,
            center_apps: self.display_mode == DisplayMode::Panel && self.panel_align == PanelAlign::Center,
            vertical: is_vert,
        }
    }

    fn count(&self) -> usize {
        self.items.len().saturating_sub(self.scroll).min(self.capacity)
    }

    /// Slides the dock in when the pointer reaches a bottom edge, and out once
    /// it has been away for a moment.
    fn poll(&mut self) {
        let _span = crate::util::perf::Span::new("dock_poll");
        let mut cursor = POINT::default();
        if unsafe { GetCursorPos(&mut cursor) }.is_err() {
            self.edge_previous = None;
            return;
        }
        self.hold_bottom_crossing(&mut cursor);
        let hidden = !self.revealed && self.slide.is_none();
        if !hidden && fullscreen_foreground(self.hwnd) {
            self.stop_slide();
            self.revealed = false;
            self.edge_previous = None;
            self.edge_held = None;
            self.reveal_at = None;
            self.close_flyout();
            self.hide_tip();
            self.hide_windows();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return;
        }
        if !self.revealed {
            if !self.autohide {
                // Back after a fullscreen app, or after the launcher closed.
                if !fullscreen_foreground(self.hwnd) {
                    self.reveal();
                }
                return;
            }
            // Dragging along the edge, such as a scroll bar, is not a request for the dock.
            let dragging =
                unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0 };
            let moved = cursor != self.last_cursor;
            self.last_cursor = cursor;
            // On a chosen screen, other screens' edges don't count.
            let monitor = cursor_monitor(cursor).filter(|m| self.fixed.is_none_or(|fixed| fixed == *m));
            let edge = self.effective_edge();
            let at_edge = monitor.is_some_and(|m| match edge {
                PanelEdge::Top => cursor.y <= m.top + 2,
                PanelEdge::Bottom => cursor.y >= m.bottom - 2,
                PanelEdge::Left => cursor.x <= m.left + 2,
                PanelEdge::Right => cursor.x >= m.right - 2,
            });
            self.reveal_at = None;
            let near_edge = monitor.is_some_and(|m| match edge {
                PanelEdge::Top => cursor.y <= m.top + (m.bottom - m.top) / 3,
                PanelEdge::Bottom => cursor.y >= m.bottom - (m.bottom - m.top) / 3,
                PanelEdge::Left => cursor.x <= m.left + (m.right - m.left) / 3,
                PanelEdge::Right => cursor.x >= m.right - (m.right - m.left) / 3,
            });
            if !dragging && at_edge && !fullscreen_foreground(self.hwnd) {
                self.listen(false);
                self.reveal_at = Some(cursor);
                self.reveal();
                self.start_poll(POLL_MS);
            } else if !near_edge {
                // Away from edge: once resting, register raw input and stop timer to maintain ~0% idle CPU.
                self.still_polls += 1;
                if self.still_polls >= STILL_POLLS && !fullscreen_foreground(self.hwnd) {
                    self.listen(true);
                    if self.listening {
                        self.stop_poll();
                        return;
                    }
                }
                self.set_poll(POLL_MS);
            } else if moved {
                // Near edge and pointer moving: track with fast poll.
                self.still_polls = 0;
                self.listen(false);
                let fast = self.poll_ms == NEAR_POLL_MS || !fullscreen_foreground(self.hwnd);
                self.set_poll(if fast { NEAR_POLL_MS } else { POLL_MS });
            } else {
                // Near edge but resting: listen for movement and stop polling.
                self.still_polls += 1;
                if self.still_polls >= STILL_POLLS && !fullscreen_foreground(self.hwnd) {
                    self.listen(true);
                    if self.listening {
                        self.stop_poll();
                        return;
                    }
                }
                self.set_poll(POLL_MS);
            }
            return;
        }
        self.listen(false);
        // Once the dock hides, a resting pointer counts its rest afresh.
        self.still_polls = 0;
        if self.autohide && self.poll_ms != POLL_MS {
            // HIDE_AFTER counts slow polls.
            self.start_poll(POLL_MS);
        }
        let mut rect = RECT::default();
        let _ = unsafe { GetWindowRect(self.hwnd, &mut rect) };
        if self.flyout_open && !self.held {
            // Activation closes the flyout on a click elsewhere; this covers
            // clicks while it could not take the foreground.
            let pressed =
                unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0 };
            let mut flyout = RECT::default();
            let _ = unsafe { GetWindowRect(self.flyout, &mut flyout) };
            let inside =
                |r: &RECT| cursor.x >= r.left && cursor.x < r.right && cursor.y >= r.top && cursor.y < r.bottom;
            if pressed && !inside(&flyout) && !inside(&rect) {
                self.close_flyout();
            }
        }
        let slack = (12 * self.dpi / 96) as i32;
        // The gap below the dock counts as on it, so the pointer can rest on the edge.
        // The dock stays while its flyout is open.
        let mut windows_rect = RECT::default();
        let windows_open = unsafe { IsWindowVisible(self.windows) }.as_bool()
            && unsafe { GetWindowRect(self.windows, &mut windows_rect) }.is_ok();
        let over_windows = windows_open
            && cursor.x >= windows_rect.left
            && cursor.x < windows_rect.right
            && cursor.y >= windows_rect.top
            && cursor.y < windows_rect.bottom;
        let near = !self.autohide
            || self.held
            || self.flyout_open
            || over_windows
            || (cursor.x >= rect.left - slack
                && cursor.x < rect.right + slack
                && cursor.y >= rect.top - slack
                && cursor.y < rect.bottom + slack);
        if near {
            self.away = 0;
        } else {
            self.away += 1;
            if self.away >= HIDE_AFTER {
                self.hide_tip();
                self.hide_windows();
                self.revealed = false;
                self.edge_previous = None;
                self.edge_held = None;
                self.reveal_at = None;
                self.start_slide(1.0);
                return;
            }
        }
        if !self.autohide {
            // Nothing to count: only fullscreen apps and clicks away from the
            // flyout matter, and the flyout and window list need a quick answer.
            let busy = self.flyout_open || windows_open || self.held;
            self.set_poll(if busy { POLL_MS } else { QUIET_POLL_MS });
        }
    }

    /// Checks sampled downward motion across stacked monitors, with no hook or clipping.
    fn hold_bottom_crossing(&mut self, cursor: &mut POINT) {
        // SAFETY: Querying mouse button state is lock-free and takes a virtual key code.
        let dragging =
            unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0 };
        if !self.visible
            || !self.autohide
            || self.suspended
            || self.held
            || dragging
            || (self.display_mode == DisplayMode::Panel && self.panel_edge != PanelEdge::Bottom)
        {
            self.edge_previous = None;
            self.edge_held = None;
            return;
        }
        let previous = self.edge_previous.replace((*cursor, Instant::now()));
        // Test the latch before resetting it: the second push can land well
        // below the edge in a single poll and must still pass through freely.
        let already_held = self.edge_held.is_some();
        if !self.revealed
            && !already_held
            && let Some((previous, sampled)) = previous
            && cursor.y > previous.y
            && logic::glided(previous, *cursor, sampled.elapsed())
            && let Some(upper) = cursor_monitor(previous)
            && let Some(lower) = cursor_monitor(*cursor)
            && upper.bottom == lower.top
            && self.fixed.is_none_or(|fixed| fixed == upper)
            && !fullscreen_foreground(self.hwnd)
        {
            let mut dpi_x = 96;
            let mut dpi_y = 96;
            // SAFETY: MonitorFromPoint handles any coordinates safely.
            let monitor = unsafe { MonitorFromPoint(previous, MONITOR_DEFAULTTONULL) };
            // SAFETY: GetDpiForMonitor reads monitor DPI when valid.
            if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_ok() {
                let scale = dpi_x.max(96) as f32 / 96.0;
                let layout_scale = logic::layout_scale(self.app_icon_size);
                let mon_w = upper.right - upper.left;
                let span = if self.display_mode == DisplayMode::Panel {
                    let margin = (logic::margin(layout_scale) * scale).round() as i32;
                    (upper.left + margin)..(upper.right - margin)
                } else {
                    let (budget, limit) = self.slot_budget(mon_w, scale, layout_scale);
                    let parts = self
                        .status
                        .parts(self.tray_host.as_ref().map(|_| tray::inline_count(&self.tray, limit)));
                    let capacity = budget.capacity(mon_w, scale, layout_scale, &parts);
                    let scroll = self.scroll.min(self.items.len().saturating_sub(capacity));
                    let count = self.items.len().saturating_sub(scroll).min(capacity);
                    let pinned = self.pinned.len().saturating_sub(scroll).min(count);
                    let layout = logic::AppLayout {
                        count,
                        pinned,
                        show_search: budget.show_search,
                        panel: None,
                        center_apps: false,
                        vertical: false,
                    };
                    let width = (layout.total_width(&parts, layout_scale) * scale).ceil() as i32;
                    let left = upper.left + (mon_w - width) / 2;
                    left..(left + width)
                };
                if let Some(held) = logic::bottom_edge_hold(&[upper, lower], previous, *cursor, span.clone(), false)
                    // SAFETY: SetCursorPos snaps the crossing pointer back onto `upper`'s edge.
                    && unsafe { SetCursorPos(held.x, held.y) }.is_ok()
                {
                    *cursor = held;
                    self.edge_previous = Some((held, Instant::now()));
                    self.edge_held = Some((upper, span));
                }
            }
        }
        if self
            .edge_held
            .as_ref()
            .is_some_and(|(upper, span)| !logic::at_held_edge(*upper, *cursor, span))
        {
            self.edge_held = None;
        }
    }

    /// Starts or restarts the poll timer at `ms`.
    fn start_poll(&mut self, ms: u32) {
        self.poll_ms = ms;
        unsafe {
            SetTimer(Some(self.hwnd), POLL_TIMER, ms, None);
        }
    }

    /// Stops the poll timer when idle.
    fn stop_poll(&mut self) {
        self.poll_ms = 0;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), POLL_TIMER);
        }
    }

    /// Changes the poll timer to `ms` unless it already runs at that interval.
    fn set_poll(&mut self, ms: u32) {
        if ms != self.poll_ms {
            self.start_poll(ms);
        }
    }

    /// Asks Windows to report pointer movement (`WM_INPUT`), or stops it. Only
    /// a resting pointer listens; a moving one is followed by the fast poll.
    fn listen(&mut self, on: bool) {
        if self.listening == on {
            return;
        }
        let device = RAWINPUTDEVICE {
            // The generic desktop page's mouse.
            usUsagePage: 0x01,
            usUsage: 0x02,
            dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
            hwndTarget: if on { self.hwnd } else { HWND::default() },
        };
        let result = unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) };
        if let Err(error) = &result {
            eprintln!("Dock pointer listener: {error}");
        }
        // Without the listener, a resting pointer keeps the slow poll as before.
        self.listening = on && result.is_ok();
    }

    /// The pointer moved while resting near the edge: follow it with the fast poll.
    fn wake(&mut self) {
        if self.listening {
            self.listen(false);
            self.still_polls = 0;
            self.start_poll(NEAR_POLL_MS);
            self.poll();
        }
    }

    /// Shows the dock, or reverses an outgoing slide at its current position.
    fn reveal(&mut self) {
        let hidden = !self.revealed && self.slide.is_none();
        self.revealed = true;
        self.away = 0;
        if hidden {
            self.slide_to = 1.0;
        }
        self.start_slide(0.0);
        self.update_status();
        self.refresh();
    }

    fn slide_value(&self) -> f32 {
        let Some(start) = self.slide else { return self.slide_to };
        logic::slide_value(
            self.slide_from,
            self.slide_to,
            start.elapsed().as_secs_f32() * 1000.0 / crate::util::perf::slowdown() / SLIDE_MS,
        )
    }

    fn start_slide(&mut self, to: f32) {
        if to > 0.5 {
            self.hide_windows();
        }
        crate::util::perf::event("slide_begin");
        self.slide_from = self.slide_value();
        self.slide_to = to;
        self.slide = Some(Instant::now());
        if !self.frame_paced {
            unsafe {
                SetTimer(Some(self.hwnd), SLIDE_TIMER, 10, None);
            }
        }
    }

    fn stop_slide(&mut self) {
        self.slide = None;
        self.slide_from = 0.0;
        self.slide_to = 0.0;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SLIDE_TIMER);
        }
    }

    fn slide_offset(&self, height: i32) -> i32 {
        let layout_scale = logic::layout_scale(self.app_icon_size);
        ((height + (logic::margin(layout_scale) * self.dpi as f32 / 96.0).round() as i32) as f32 * self.slide_value())
            .round() as i32
    }

    fn step_slide(&mut self) {
        let _span = crate::util::perf::Span::new("slide");
        crate::util::perf::event("slide_frame");
        let tick = Instant::now();
        let elapsed = self.slide.map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0);
        let mut rect = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut rect);
            if self
                .slide
                .is_some_and(|start| start.elapsed().as_secs_f32() * 1000.0 / crate::util::perf::slowdown() >= SLIDE_MS)
            {
                self.slide = None;
                let _ = KillTimer(Some(self.hwnd), SLIDE_TIMER);
            }
            let offset = self.slide_offset(rect.bottom - rect.top);
            let _ = SetWindowPos(
                self.hwnd,
                None,
                rect.left,
                self.top + offset,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            if self.slide.is_none() {
                if !self.revealed {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.publish_rects();
            }
        }
        if crate::util::perf::hook_on("WISP_FRAME_TIMING") {
            eprintln!(
                "slide frame timestamp_ms={elapsed:.3} work_ms={:.3}",
                tick.elapsed().as_secs_f64() * 1000.0
            );
        }
    }

    fn animate_hover(&mut self) {
        if self.hover_tick.is_none() {
            self.hover_tick = Some(Instant::now());
        }
        if !self.frame_paced {
            // SAFETY: Arms HOVER_TIMER when hover animation is not paced by the launcher frame loop.
            unsafe {
                SetTimer(Some(self.hwnd), HOVER_TIMER, 10, None);
            }
        }
    }

    fn step_hover(&mut self) {
        let now = Instant::now();
        let step = self.hover_tick.replace(now).map_or(1.0, |last| {
            now.duration_since(last).as_secs_f32() * 1000.0 / crate::util::perf::slowdown() / HOVER_MS
        });
        self.hover_levels.resize(self.items.len() + 1, 0.0);
        let mut moving = false;
        for (index, level) in self.hover_levels.iter_mut().enumerate() {
            let goal = if self.hover == Some(index) { 1.0 } else { 0.0 };
            *level += (goal - *level).clamp(-step, step);
            moving |= *level != goal;
        }
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
            if !moving {
                self.hover_tick = None;
                if !self.frame_paced {
                    let _ = KillTimer(Some(self.hwnd), HOVER_TIMER);
                }
            }
        }
    }

    fn prepare_visible_artwork(&mut self) {
        let size = logic::icon_pixels(self.dpi, self.app_icon_size);
        let visible = self
            .items
            .iter()
            .skip(self.scroll)
            .take(self.capacity)
            .map(|item| (item.app.id.as_str(), item.app.path.as_deref()));
        self.artwork.prepare(self.hwnd, size, visible);
    }

    fn place(&mut self) {
        let previous = (
            self.dpi,
            self.left,
            self.top,
            self.width,
            self.height,
            self.scroll,
            self.capacity,
        );
        if self.suspended {
            return;
        }
        unsafe {
            // The dock appears on its chosen screen, or on the screen whose
            // bottom edge the pointer touched.
            let mut cursor = POINT::default();
            if let Some(point) = self.reveal_at.filter(|_| self.autohide && self.revealed) {
                cursor = point;
            } else if self.autohide {
                let _ = GetCursorPos(&mut cursor);
            }
            let monitor = if let Some(fixed) = self.fixed {
                MonitorFromRect(&fixed, MONITOR_DEFAULTTOPRIMARY)
            } else {
                MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY)
            };
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return;
            }
            // Move first, then query the window's new monitor DPI. Skipped on the
            // same monitor, where the jump would show.
            if MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONULL) != monitor {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    info.rcMonitor.left,
                    info.rcMonitor.bottom - 60,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW,
                );
            }
            self.dpi = self.held_dpi.unwrap_or_else(|| GetDpiForWindow(self.hwnd)).max(96);
            let scale = self.dpi as f32 / 96.0;
            // Notification icons are rendered for the DPI they are shown at.
            let size = tray::icon_size(self.dpi);
            if self
                .tray
                .iter()
                .any(|shown| shown.pixels.as_ref().is_some_and(|p| p.width != size as u32))
            {
                let icons = std::mem::take(&mut self.tray)
                    .into_iter()
                    .map(|shown| shown.icon)
                    .collect();
                (self.tray, self.inline, self.hidden) = tray::update(Vec::new(), icons, size, self.inline_limit);
            }
            let layout_scale = logic::layout_scale(self.app_icon_size);
            // For vertical panels (Left/Right) the main axis is height; for horizontal
            // (Top/Bottom and all Dock modes) the main axis is width.
            // Using the wrong axis here let landscape monitors admit far more slots than
            // the panel's height could display, breaking overflow/scroll behaviour.
            let mon_span = if self.is_effective_vertical() {
                info.rcMonitor.bottom - info.rcMonitor.top
            } else {
                info.rcMonitor.right - info.rcMonitor.left
            };
            let (budget, limit) = self.slot_budget(mon_span, scale, layout_scale);
            self.search_visible = budget.show_search;
            if self.inline_limit != limit {
                self.inline_limit = limit;
                tray::arrange(&self.tray, limit, &mut self.inline, &mut self.hidden);
                self.flyout_hover = None;
                if matches!(self.hover_part, Some(logic::Part::Tray(_))) {
                    self.hover_part = None;
                }
                if matches!(self.tip_target, Some(tray::Tip::Inline(_) | tray::Tip::Flyout(_))) {
                    self.hide_tip();
                }
            }
            let parts = self.parts();
            self.capacity = budget.capacity(mon_span, scale, layout_scale, &parts);
            self.scroll = self.scroll.min(self.items.len().saturating_sub(self.capacity));
            self.prepare_visible_artwork();
            let height = (logic::height(layout_scale) * scale).round() as i32;
            let margin = (logic::margin(layout_scale) * scale).round() as i32;
            let (x, y, width, height, radius) = if self.display_mode == DisplayMode::Panel {
                let mon_w = info.rcMonitor.right - info.rcMonitor.left;
                let mon_h = info.rcMonitor.bottom - info.rcMonitor.top;
                match self.panel_edge {
                    PanelEdge::Top => {
                        let w = mon_w - 2 * margin;
                        let x = info.rcMonitor.left + margin;
                        let y = info.rcMonitor.top + margin;
                        self.top = y;
                        self.left = x;
                        self.width = w;
                        self.height = height;
                        (x, y, w, height, 6.0)
                    }
                    PanelEdge::Bottom => {
                        let w = mon_w - 2 * margin;
                        let x = info.rcMonitor.left + margin;
                        let y = info.rcMonitor.bottom - height - margin;
                        self.top = y;
                        self.left = x;
                        self.width = w;
                        self.height = height;
                        (x, y, w, height, 6.0)
                    }
                    PanelEdge::Left => {
                        let h = mon_h - 2 * margin;
                        let x = info.rcMonitor.left + margin;
                        let y = info.rcMonitor.top + margin;
                        self.top = y;
                        self.left = x;
                        self.width = height;
                        self.height = h;
                        (x, y, height, h, 6.0)
                    }
                    PanelEdge::Right => {
                        let h = mon_h - 2 * margin;
                        let x = info.rcMonitor.right - height - margin;
                        let y = info.rcMonitor.top + margin;
                        self.top = y;
                        self.left = x;
                        self.width = height;
                        self.height = h;
                        (x, y, height, h, 6.0)
                    }
                }
            } else {
                let width = (self.app_layout().total_width(&parts, layout_scale) * scale).ceil() as i32;
                let x = info.rcMonitor.left + (info.rcMonitor.right - info.rcMonitor.left - width) / 2;
                self.top = info.rcMonitor.bottom - height - margin;
                self.left = x;
                self.width = width;
                self.height = height;
                let y = self.top + self.slide_offset(height);
                (x, y, width, height, 8.0)
            };
            crate::theme::shape(self.hwnd, width, height, radius * layout_scale, self.dpi);
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE);
        }
        if previous
            != (
                self.dpi,
                self.left,
                self.top,
                self.width,
                self.height,
                self.scroll,
                self.capacity,
            )
        {
            self.hide_windows();
        }
        // The chevron and icons move whenever the dock's width changes.
        if self.flyout_open {
            self.layout_flyout();
        }
        if unsafe { IsWindowVisible(self.tip) }.as_bool() {
            self.show_tip();
        }
        self.publish_rects();
    }

    /// The status parts, with the notification area while the dock hosts it.
    fn parts(&self) -> logic::Parts {
        self.status.parts(self.tray_host.as_ref().map(|_| self.inline.len()))
    }

    /// A part's rectangle on screen where the dock rests, in physical pixels.
    fn part_rect(&self, part: logic::Part) -> Option<RECT> {
        let scale = self.dpi as f32 / 96.0;
        let main_pos = self
            .app_layout()
            .part_left(part, &self.parts(), logic::layout_scale(self.app_icon_size))?;
        let px = |dip: f32| (dip * scale).round() as i32;
        let layout_scale = logic::layout_scale(self.app_icon_size);
        let thickness = logic::height(layout_scale);

        if self.is_effective_vertical() {
            let top = self.top + px(main_pos);
            let bottom = top + px(part.width_scaled(layout_scale));
            Some(RECT {
                left: self.left,
                top,
                right: self.left + px(thickness),
                bottom,
            })
        } else {
            let rect = self.surface_rect;
            let x = |dip| match rect {
                Some(rect) => {
                    rect.left
                        + (px(dip) as f32 * (rect.right - rect.left) as f32 / self.width.max(1) as f32).round() as i32
                }
                None => self.left + px(dip),
            };
            let top = rect.map_or(self.top + self.slide_offset(px(thickness)), |r| {
                r.bottom - px(thickness)
            });
            Some(RECT {
                left: x(main_pos),
                top,
                right: x(main_pos + part.width_scaled(layout_scale)),
                bottom: top + px(thickness),
            })
        }
    }

    /// An app slot's rectangle on screen where the dock rests, in physical pixels.
    fn item_rect(&self, slot: usize) -> RECT {
        let scale = self.dpi as f32 / 96.0;
        let px = |dip: f32| (dip * scale).round() as i32;
        let layout_scale = logic::layout_scale(self.app_icon_size);
        let thickness = logic::height(layout_scale);
        let main_pos = self.app_layout().left(slot, layout_scale);

        if self.is_effective_vertical() {
            let top = self.top + px(main_pos);
            let bottom = top + px(logic::slot(layout_scale));
            RECT {
                left: self.left,
                top,
                right: self.left + px(thickness),
                bottom,
            }
        } else {
            let rect = self.surface_rect;
            let x = |dip| match rect {
                Some(rect) => {
                    rect.left
                        + (px(dip) as f32 * (rect.right - rect.left) as f32 / self.width.max(1) as f32).round() as i32
                }
                None => self.left + px(dip),
            };
            let top = rect.map_or(self.top + self.slide_offset(px(thickness)), |r| {
                r.bottom - px(thickness)
            });
            RECT {
                left: x(main_pos),
                top,
                right: x(main_pos + logic::slot(layout_scale)),
                bottom: top + px(thickness),
            }
        }
    }

    /// A flyout cell's rectangle on screen, in physical pixels.
    fn cell_rect(&self, index: usize) -> RECT {
        let scale = self.dpi as f32 / 96.0;
        let mut flyout = RECT::default();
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
    fn publish_rects(&self) {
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

    /// Rereads the tray host's icons.
    fn sync_tray(&mut self) {
        let icons = self.tray_host.as_ref().map(TrayHost::icons).unwrap_or_default();
        let size = tray::icon_size(self.dpi);
        (self.tray, self.inline, self.hidden) =
            tray::update(std::mem::take(&mut self.tray), icons, size, self.inline_limit);
        if self.flyout_hover.is_some_and(|i| i >= self.hidden.len()) {
            self.flyout_hover = None;
        }
        let stale = match self.tip_target {
            Some(tray::Tip::Inline(i)) => i >= self.inline.len(),
            Some(tray::Tip::Flyout(i)) => i >= self.hidden.len(),
            Some(tray::Tip::Chevron) => self.tray_host.is_none(),
            // The desktop pill has nothing to do with the tray.
            None => false,
        };
        if stale {
            self.hide_tip();
        }
        if self.tray_host.is_none() {
            self.close_flyout();
        }
        self.place();
        if self.held {
            self.apply_hold();
        }
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// Shows the demo's held flyout or tooltip once the icons are known.
    fn apply_hold(&mut self) {
        if self.tray_host.is_none() {
            return;
        }
        if let Some(hover) = self.held_flyout {
            if !self.flyout_open {
                self.open_flyout();
            }
            self.flyout_hover = hover.filter(|&i| i < self.flyout_grid.visible(&self.hidden).len());
            self.tip_target = self.flyout_hover.map(tray::Tip::Flyout);
        } else {
            self.tip_target = match self.hover_part {
                Some(logic::Part::Chevron) => Some(tray::Tip::Chevron),
                Some(logic::Part::Tray(i)) if i < self.inline.len() => Some(tray::Tip::Inline(i)),
                _ => None,
            };
        }
        self.show_tip();
        unsafe {
            let _ = InvalidateRect(Some(self.flyout), None, false);
        }
    }

    fn toggle_flyout(&mut self) {
        if self.flyout_open {
            self.close_flyout();
        } else {
            self.open_flyout();
        }
    }

    fn open_flyout(&mut self) {
        self.hide_tip();
        self.hide_windows();
        self.flyout_open = true;
        self.flyout_hover = None;
        self.flyout_grid = tray_page::Grid::default();
        self.layout_flyout();
        if !self.flyout_open {
            return;
        }
        unsafe {
            let _ = ShowWindow(self.flyout, SW_SHOWNA);
            // The click on the chevron lets LeanShell take the foreground, which
            // the flyout needs for Esc and to close on a click elsewhere.
            if !self.held {
                let _ = SetForegroundWindow(self.flyout);
            }
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
        self.publish_rects();
    }

    fn flyout_page_changed(&mut self) {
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
    fn layout_flyout(&mut self) {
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
        unsafe {
            let _ = SetWindowPos(self.flyout, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE);
            let _ = InvalidateRect(Some(self.flyout), None, false);
        }
    }

    fn close_flyout(&mut self) {
        if !self.flyout_open {
            return;
        }
        self.flyout_open = false;
        self.flyout_hover = None;
        if matches!(self.tip_target, Some(tray::Tip::Flyout(_))) {
            self.hide_tip();
        }
        unsafe {
            let _ = ShowWindow(self.flyout, SW_HIDE);
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
        self.publish_rects();
    }

    /// Sends a gesture on `tray[index]` to its app, as Explorer would.
    /// `center` is the icon's center on screen.
    fn click_tray(&mut self, index: usize, action: Action, center: POINT) {
        let Some(shown) = self.tray.get(index) else { return };
        let key = shown.icon.key();
        let double = Duration::from_millis(unsafe { GetDoubleClickTime() }.into());
        let action = match action {
            Action::Click
                if self
                    .tray_click
                    .is_some_and(|(last, at)| last == key && at.elapsed() < double) =>
            {
                self.tray_click = None;
                Action::DoubleClick
            }
            Action::Click => {
                self.tray_click = Some((key, Instant::now()));
                Action::Click
            }
            other => other,
        };
        self.hide_tip();
        if let Err(error) = tray_host::invoke(&self.tray[index].icon, action, center.x, center.y) {
            eprintln!("Dock notification icon: {error}");
        }
    }

    /// An inline icon's gesture; its anchor is the icon's center.
    fn click_inline(&mut self, position: usize, action: Action) {
        let (Some(&index), Some(rect)) = (self.inline.get(position), self.part_rect(logic::Part::Tray(position)))
        else {
            return;
        };
        let center = POINT {
            x: (rect.left + rect.right) / 2,
            y: (rect.top + rect.bottom) / 2,
        };
        self.click_tray(index, action, center);
    }

    /// The pointer rests on `target`; its tooltip follows after a moment.
    fn hover_tip(&mut self, target: Option<tray::Tip>) {
        // The open flyout already shows what the chevron's tooltip offers.
        let target = target.filter(|&t| !(t == tray::Tip::Chevron && self.flyout_open));
        if self.tip_target == target || self.held {
            return;
        }
        self.hide_tip();
        self.tip_target = target;
        if target.is_some() {
            self.hide_windows();
            unsafe {
                SetTimer(Some(self.hwnd), TIP_TIMER, TIP_MS, None);
            }
        }
    }

    /// Lists the windows of the app under the pointer, or of none.
    fn hover_windows(&mut self, slot: Option<usize>) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), WINDOWS_HIDE_TIMER);
        }
        let slot = slot.filter(|&slot| {
            self.window_list_mode != WindowListMode::Off
                && self
                    .item_at(slot)
                    .is_some_and(|item| logic::show_window_list(self.window_list_mode, item.windows.len()))
        });
        if self.windows_slot == slot {
            return;
        }
        let shown = self.windows_slot.is_some();
        self.hide_windows();
        self.windows_slot = slot;
        if slot.is_some() {
            self.hide_tip();
            unsafe {
                let _ = SetTimer(Some(self.hwnd), WINDOWS_TIMER, if shown { 0 } else { TIP_MS }, None);
            }
        }
    }

    /// The item in a visible slot.
    fn item_at(&self, slot: usize) -> Option<&Item> {
        slot.checked_sub(1).and_then(|i| self.items.get(i + self.scroll))
    }

    /// Hides the window list and forgets its windows.
    fn hide_windows(&mut self) {
        self.windows_slot = None;
        self.windows_hover = None;
        self.windows_page.clear();
        unsafe {
            let _ = KillTimer(Some(self.hwnd), WINDOWS_TIMER);
            let _ = KillTimer(Some(self.hwnd), WINDOWS_HIDE_TIMER);
            let _ = ShowWindow(self.windows, SW_HIDE);
        }
    }

    /// Keeps the list a moment while the pointer crosses to it, then hides it.
    fn leave_windows(&mut self) {
        if self.windows_slot.is_none() {
            return;
        }
        let shown = unsafe { IsWindowVisible(self.windows) }.as_bool();
        if !shown {
            // It never appeared, so a pending hover is now stale.
            self.hide_windows();
            return;
        }
        unsafe {
            let _ = SetTimer(Some(self.hwnd), WINDOWS_HIDE_TIMER, WINDOWS_HIDE_MS, None);
        }
    }

    fn prefetch_jump_list(&self) {
        let Some(slot) = self.windows_slot else { return };
        let Some(item) = self.item_at(slot) else { return };
        let windows: Vec<isize> = item.windows.iter().map(|w| w.hwnd).collect();
        jump_lists::prefetch(&item.app.id, item.app.path.as_deref(), &windows);
    }

    /// Draws the hovered app's windows above its icon.
    fn show_windows(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), WINDOWS_TIMER);
        }
        if !self.visible || self.suspended || self.fullscreen || !self.revealed || self.slide_to > 0.5 {
            self.hide_windows();
            return;
        }
        let Some(slot) = self.windows_slot else { return };
        let Some(item) = slot.checked_sub(1).and_then(|i| self.items.get(i + self.scroll)) else {
            self.hide_windows();
            return;
        };
        if !logic::show_window_list(self.window_list_mode, item.windows.len()) {
            self.hide_windows();
            return;
        }
        self.windows_page.open(item.windows.iter().map(|window| window.hwnd));
        self.windows_hover = None;
        self.layout_windows(slot);
    }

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
    fn refresh_window_titles(&mut self) {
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
    fn layout_windows(&mut self, slot: usize) {
        let scale = self.dpi as f32 / 96.0;
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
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
    fn windows_hit(&self, lp: LPARAM) -> Option<usize> {
        let scale = self.dpi as f32 / 96.0;
        let y = ((lp.0 >> 16) as i16) as f32 / scale;
        self.windows_page.hit(y)
    }

    fn hide_tip(&mut self) {
        self.tip_target = None;
        self.desktop_pill = None;
        self.volume_pill = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), DESKTOP_TIMER);
            let _ = KillTimer(Some(self.hwnd), VOLUME_OSD_TIMER);
            let _ = KillTimer(Some(self.hwnd), TIP_TIMER);
            let _ = ShowWindow(self.tip, SW_HIDE);
        }
    }

    /// Shows the tooltip above what the pointer rests on.
    fn show_tip(&mut self) {
        self.volume_pill = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), VOLUME_OSD_TIMER);
            let _ = KillTimer(Some(self.hwnd), TIP_TIMER);
        }
        let (text, anchor) = match self.tip_target {
            Some(tray::Tip::Chevron) => ("Show hidden icons".to_string(), self.part_rect(logic::Part::Chevron)),
            Some(tray::Tip::Inline(i)) => (
                self.inline
                    .get(i)
                    .map(|&i| self.tray[i].icon.tip.clone())
                    .unwrap_or_default(),
                self.part_rect(logic::Part::Tray(i)),
            ),
            Some(tray::Tip::Flyout(i)) => (
                self.flyout_grid
                    .visible(&self.hidden)
                    .get(i)
                    .and_then(|&index| self.tray.get(index))
                    .map(|shown| shown.icon.tip.clone())
                    .unwrap_or_default(),
                Some(self.cell_rect(i)),
            ),
            None => return,
        };
        let text = text.trim().to_string();
        let Some(anchor) = anchor.filter(|_| !text.is_empty()) else {
            return;
        };
        let scale = self.dpi as f32 / 96.0;
        let Ok((width, height)) = self.tip_renderer.measure_tip(&text, TIP_MAX) else {
            return;
        };
        let (width, height) = ((width * scale).ceil() as i32, (height * scale).ceil() as i32);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            let _ = GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST), &mut info);
        }
        let gap = (6.0 * scale).round() as i32;
        let (x, y) = match self.effective_edge() {
            PanelEdge::Top => (
                ((anchor.left + anchor.right - width) / 2)
                    .min(info.rcMonitor.right - gap - width)
                    .max(info.rcMonitor.left + gap),
                anchor.bottom + gap,
            ),
            PanelEdge::Bottom => (
                ((anchor.left + anchor.right - width) / 2)
                    .min(info.rcMonitor.right - gap - width)
                    .max(info.rcMonitor.left + gap),
                anchor.top - gap - height,
            ),
            PanelEdge::Left => (
                anchor.right + gap,
                ((anchor.top + anchor.bottom - height) / 2)
                    .min(info.rcMonitor.bottom - gap - height)
                    .max(info.rcMonitor.top + gap),
            ),
            PanelEdge::Right => (
                anchor.left - gap - width,
                ((anchor.top + anchor.bottom - height) / 2)
                    .min(info.rcMonitor.bottom - gap - height)
                    .max(info.rcMonitor.top + gap),
            ),
        };
        self.tip_text = text;
        unsafe {
            let _ = SetWindowPos(
                self.tip,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(Some(self.tip), None, false);
        }
    }

    /// Offers LeanShell settings, window management, and full shell recovery.
    fn panel_menu(&mut self) {
        self.close_flyout();
        self.hide_tip();
        self.hide_windows();
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let _ = AppendMenuW(menu, MF_STRING, 100, w!("LeanShell Settings"));
            let _ = AppendMenuW(menu, MF_STRING, 101, w!("Task View (Win+Tab)"));
            let _ = AppendMenuW(menu, MF_STRING, 102, w!("Toggle Window Tiling (Win+T)"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, 999, w!("Restore Windows Explorer & Quit"));
            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            let _ = SetForegroundWindow(self.hwnd);
            let command = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                None,
                self.hwnd,
                None,
            )
            .0;
            let _ = DestroyMenu(menu);
            match command {
                100 => {
                    if let Err(error) = crate::launch::settings(false) {
                        eprintln!("Dock settings launch: {error}");
                    }
                }
                101 => {
                    let _ = PostMessageW(Some(self.owner), WM_WM_ACTION, WPARAM(1), LPARAM(0));
                }
                102 => {
                    let _ = PostMessageW(Some(self.owner), WM_WM_ACTION, WPARAM(2), LPARAM(0));
                }
                999 => {
                    let _ = PostMessageW(Some(self.owner), crate::messages::WM_APP_QUIT, WPARAM(2), LPARAM(0));
                }
                _ => {}
            }
        }
    }

    fn hit(&self, lp: LPARAM) -> Option<usize> {
        let scale = self.dpi as f32 / 96.0;
        self.app_layout().hit(
            (lp.0 as i16) as f32 / scale,
            ((lp.0 >> 16) as i16) as f32 / scale,
            logic::layout_scale(self.app_icon_size),
        )
    }

    fn hit_part(&self, lp: LPARAM) -> Option<logic::Part> {
        let scale = self.dpi as f32 / 96.0;
        self.app_layout().part_hit(
            (lp.0 as i16) as f32 / scale,
            ((lp.0 >> 16) as i16) as f32 / scale,
            &self.parts(),
            logic::layout_scale(self.app_icon_size),
        )
    }

    /// The speaker toggles mute; the clock opens the calendar and notifications;
    /// the battery opens its settings. The chevron toggles the flyout, and
    /// notification icons get the click.
    fn click_part(&mut self, part: logic::Part) {
        let target = match part {
            logic::Part::Chevron => {
                self.toggle_flyout();
                return;
            }
            logic::Part::Tray(position) => {
                self.click_inline(position, Action::Click);
                return;
            }
            logic::Part::Volume => {
                if let Some(volume) = self.status.volume
                    && let Err(error) = crate::commands::audio::set_mute(!volume.muted)
                {
                    eprintln!("Dock mute: {error}");
                }
                self.update_status();
                return;
            }
            logic::Part::Clock => {
                // SAFETY: Posts notification to owner launcher HWND to open Now surface.
                unsafe {
                    let _ = PostMessageW(Some(self.owner), WM_SHOW_NOW, WPARAM(0), LPARAM(0));
                }
                return;
            }
            logic::Part::Battery => "ms-settings:batterysaver",
        };
        if let Err(error) = crate::launch::open(target) {
            eprintln!("Dock status: {error}");
        }
    }

    /// Wheel `delta` over the dock switches desktops a notch at a time,
    /// negative toward the right.
    fn wheel_desktops(&mut self, delta: i32) {
        if self.desktop_switched.is_some_and(|at| at.elapsed() < DESKTOP_PAUSE) {
            self.desktop_travel = 0;
            return;
        }
        let (step, travel) = logic::wheel_desktop(self.desktop_travel, delta);
        self.desktop_travel = travel;
        let Some(right) = step else { return };
        // Explorer updates its list after the switch, so a showing pill knows better.
        let mut desktops = self.desktop_pill.take().unwrap_or_else(desktops::read);
        let target = if right {
            desktops.current + 1
        } else {
            desktops.current.wrapping_sub(1)
        };
        // Like Windows, the ends don't wrap around. The pill still shows where you are.
        if target < desktops.names.len() {
            desktops::switch(right);
            desktops.current = target;
            self.desktop_switched = Some(Instant::now());
        }
        self.show_desktops(desktops);
    }

    /// Shows the desktops in a pill adjacent to the dock or panel for a moment.
    fn show_desktops(&mut self, desktops: desktops::Desktops) {
        self.hide_windows();
        self.tip_target = None;
        self.volume_pill = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), VOLUME_OSD_TIMER);
        }
        let Some(name) = desktops.names.get(desktops.current) else {
            return;
        };
        let Ok((width, height)) = self.tip_renderer.measure_desktops(desktops.names.len(), name) else {
            return;
        };
        let scale = self.dpi as f32 / 96.0;
        let (width, height) = ((width * scale).ceil() as i32, (height * scale).ceil() as i32);
        let gap = (6.0 * scale).round() as i32;
        let edge = self.effective_edge();
        self.desktop_pill = Some(desktops);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIP_TIMER);
            let mut dock = RECT::default();
            let _ = GetWindowRect(self.hwnd, &mut dock);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST), &mut info);
            let (x, y) = match edge {
                PanelEdge::Top => (
                    ((dock.left + dock.right - width) / 2)
                        .min(info.rcMonitor.right - gap - width)
                        .max(info.rcMonitor.left + gap),
                    dock.bottom + gap,
                ),
                PanelEdge::Bottom => (
                    ((dock.left + dock.right - width) / 2)
                        .min(info.rcMonitor.right - gap - width)
                        .max(info.rcMonitor.left + gap),
                    dock.top - gap - height,
                ),
                PanelEdge::Left => (
                    dock.right + gap,
                    ((dock.top + dock.bottom - height) / 2)
                        .min(info.rcMonitor.bottom - gap - height)
                        .max(info.rcMonitor.top + gap),
                ),
                PanelEdge::Right => (
                    dock.left - gap - width,
                    ((dock.top + dock.bottom - height) / 2)
                        .min(info.rcMonitor.bottom - gap - height)
                        .max(info.rcMonitor.top + gap),
                ),
            };
            let _ = SetWindowPos(
                self.tip,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(Some(self.tip), None, false);
            if !self.held {
                SetTimer(Some(self.hwnd), DESKTOP_TIMER, DESKTOP_PILL_MS, None);
            }
        }
    }

    /// Shows a Direct2D Volume/Mute OSD pill on the active monitor even if the dock is hidden.
    fn show_volume_osd(&mut self, percent: u32, muted: bool) {
        self.update_status();
        self.tip_target = None;
        self.desktop_pill = None;
        self.volume_pill = Some((percent, muted));
        let (w_dip, h_dip) = self.tip_renderer.measure_volume_osd();
        let scale = self.dpi as f32 / 96.0;
        let (width, height) = ((w_dip * scale).ceil() as i32, (h_dip * scale).ceil() as i32);
        let gap = (12.0 * scale).round() as i32;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIP_TIMER);
            let _ = KillTimer(Some(self.hwnd), DESKTOP_TIMER);
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let monitor = match self.fixed {
                Some(fixed) => MonitorFromRect(&fixed, MONITOR_DEFAULTTONEAREST),
                None => MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST),
            };
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(monitor, &mut info);
            let x = info.rcMonitor.left + (info.rcMonitor.right - info.rcMonitor.left - width) / 2;
            let dock_visible = IsWindowVisible(self.hwnd).as_bool() && (!self.autohide || self.revealed);
            let y = if dock_visible {
                let mut dock = RECT::default();
                let _ = GetWindowRect(self.hwnd, &mut dock);
                match self.effective_edge() {
                    PanelEdge::Top => dock.bottom + gap,
                    PanelEdge::Bottom => dock.top - gap - height,
                    PanelEdge::Left | PanelEdge::Right => {
                        info.rcMonitor.bottom - (48.0 * scale).round() as i32 - height
                    }
                }
            } else {
                info.rcMonitor.bottom - (48.0 * scale).round() as i32 - height
            };
            let _ = SetWindowPos(
                self.tip,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(Some(self.tip), None, false);
            if !self.held {
                SetTimer(Some(self.hwnd), VOLUME_OSD_TIMER, VOLUME_OSD_MS, None);
            }
        }
    }

    /// Wheel `delta` over the speaker changes the volume by 2% a notch.
    fn wheel_volume(&mut self, delta: i32) {
        let Some(volume) = self.status.volume else { return };
        let (percent, rest) = logic::wheel_volume(volume.percent, self.wheel + delta);
        self.wheel = rest;
        if (percent != volume.percent || (percent == 0 && !volume.muted))
            && let Err(error) = crate::commands::audio::set_volume(percent)
        {
            eprintln!("Dock volume: {error}");
        }
        self.update_status();
    }

    /// Rereads the status, redrawing if it changed.
    fn update_status(&mut self) {
        let _span = crate::util::perf::Span::new("status");
        let status = status::read();
        if status != self.status {
            self.status = status;
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    fn click(&mut self, index: usize, new_instance: bool) {
        if index == 0 {
            unsafe {
                let _ = PostMessageW(Some(self.owner), WM_SHOW_LAUNCHER, WPARAM(0), LPARAM(0));
            }
        } else if let Some(item) = self.items.get(index - 1 + self.scroll) {
            if !new_instance && let Some(window) = item.windows.first() {
                // Clicking the app already in front minimizes it, as its
                // taskbar button does; any other click brings it forward.
                if item.windows.iter().any(|w| open_windows::is_foreground(w.hwnd)) {
                    for window in &item.windows {
                        if let Err(error) = open_windows::minimize(window.hwnd) {
                            eprintln!("Dock minimize: {error}");
                        }
                    }
                } else if let Err(error) = open_windows::focus(window.hwnd) {
                    eprintln!("Dock activation: {error}");
                }
            } else {
                let result = if self.apps.iter().any(|app| app.id == item.app.id) {
                    crate::launch::app(&item.app.id, item.app.path.as_deref(), false)
                } else if let Some(path) = &item.app.path {
                    crate::launch::open(path)
                } else {
                    crate::launch::app(&item.app.id, None, false)
                };
                if let Err(error) = result {
                    eprintln!("Dock launch: {error}");
                }
            }
        }
    }

    fn menu(&mut self, index: usize) {
        let Some(item) = index.checked_sub(1).and_then(|i| self.items.get(i + self.scroll)) else {
            return;
        };
        let windows: Vec<_> = item.windows.clone();
        let id = item.app.id.clone();
        let app_name = item.app.name.clone();
        let path = item.app.path.clone();
        let pinned = self.pinned.iter().any(|pin| pin.id.eq_ignore_ascii_case(&id));
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };

            // 1. If multiple windows are open, display window switcher entries at the top
            if windows.len() > 1 {
                for (w_idx, window) in windows.iter().enumerate().take(10) {
                    // Truncate on char boundaries (not bytes) to avoid panics on multi-byte chars.
                    let title = if window.title.chars().count() > 45 {
                        let truncated: String = window.title.chars().take(42).collect();
                        format!("{truncated}...")
                    } else if window.title.is_empty() {
                        format!("{app_name} (Window {})", w_idx + 1)
                    } else {
                        window.title.clone()
                    };
                    let wide_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
                    let _ = AppendMenuW(menu, MF_STRING, 100 + w_idx, PCWSTR(wide_title.as_ptr()));
                }
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            }

            // 2. Jump Lists (Recent, Frequent, Tasks)
            let win_hwnds: Vec<isize> = windows.iter().map(|w| w.hwnd).collect();
            let jumps = jump_lists::read(&id, path.as_deref(), &win_hwnds);
            self.jump_items.clear();
            for section in jumps {
                if !section.items.is_empty() {
                    let header: Vec<u16> = section.title.encode_utf16().chain(std::iter::once(0)).collect();
                    let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(header.as_ptr()));
                    for item in section.items {
                        let cmd = jump_lists::MENU_FIRST + self.jump_items.len();
                        let wide: Vec<u16> = item.title.encode_utf16().chain(std::iter::once(0)).collect();
                        let _ = AppendMenuW(menu, MF_STRING, cmd, PCWSTR(wide.as_ptr()));
                        self.jump_items.push(item);
                    }
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                }
            }

            // 3. Launch actions (New window, Run as Administrator, Open File Location, Properties)
            let _ = AppendMenuW(menu, MF_STRING, 10, w!("New window"));
            if path.is_some() {
                let _ = AppendMenuW(menu, MF_STRING, 11, w!("Run as administrator"));
                let _ = AppendMenuW(menu, MF_STRING, 12, w!("Open file location"));
                let _ = AppendMenuW(menu, MF_STRING, 13, w!("Properties"));
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            // 3. Pin / unpin actions
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                1,
                if pinned {
                    w!("Unpin from dock")
                } else {
                    w!("Pin to dock")
                },
            );
            if pinned {
                let _ = AppendMenuW(menu, MF_STRING, 3, w!("Unpin all"));
            }

            // 4. Close action
            let close_text = if windows.len() > 1 {
                w!("Close all windows")
            } else {
                w!("Close window")
            };
            let _ = AppendMenuW(
                menu,
                MF_STRING | if windows.is_empty() { MF_GRAYED } else { MF_ENABLED },
                2,
                close_text,
            );

            let owners: Vec<_> = windows
                .iter()
                .map(|w| open_windows::owner(w.hwnd, window_aumid(HWND(w.hwnd as _)).as_deref()))
                .collect();
            let shell = owners.contains(&open_windows::Owner::Shell);
            let mut pids: Vec<u32> = owners
                .iter()
                .filter_map(|owner| match owner {
                    open_windows::Owner::Process(pid) => Some(*pid),
                    _ => None,
                })
                .collect();
            pids.sort_unstable();
            pids.dedup();
            let ending = (!shell && end_task_enabled())
                .then(|| open_windows::EndTask::open(&pids))
                .filter(open_windows::EndTask::has_target);
            if ending.is_some() {
                let _ = AppendMenuW(menu, MF_STRING, 20, w!("End task"));
            }

            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            // Use the dock as menu owner. Its wndproc rejects RefCell reentrancy.
            let _ = SetForegroundWindow(self.hwnd);
            let command = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                None,
                self.hwnd,
                None,
            )
            .0;
            let _ = DestroyMenu(menu);

            if command == 1 {
                self.toggle_pin(&id);
            } else if command == 3 {
                self.pinned.clear();
                self.save_pins();
            } else if command == 2 {
                for window in &windows {
                    let _ = open_windows::close(window.hwnd);
                }
            } else if command == 20 {
                if let Some(ending) = ending
                    && let Err(error) = ending.end()
                {
                    let hint = if error.denied {
                        " It may be running as another user or protected by Windows. Task Manager can end it."
                    } else {
                        ""
                    };
                    crate::tray::notify(
                        self.hwnd,
                        crate::channel::NAME,
                        &format!("Could not end task: {}{hint}", error.message),
                        true,
                    );
                }
            } else if command == 10 {
                let _ = crate::launch::app(&id, path.as_deref(), false);
            } else if command == 11 {
                let _ = crate::launch::app(&id, path.as_deref(), true);
            } else if command == 12 {
                if let Some(p) = &path {
                    let _ = crate::launch::reveal(p);
                }
            } else if command == 13 {
                if let Some(p) = &path
                    && let Err(error) = crate::launch::properties(p)
                {
                    eprintln!("Dock properties: {error}");
                }
            } else if (100..100 + windows.len()).contains(&(command as usize)) {
                let w_idx = (command as usize) - 100;
                if let Some(w) = windows.get(w_idx) {
                    let _ = open_windows::focus(w.hwnd);
                }
            } else if let Some(jump_idx) = (command as usize).checked_sub(jump_lists::MENU_FIRST)
                && let Some(item) = self.jump_items.get(jump_idx)
                && let Err(e) = item.invoke()
            {
                eprintln!("Jump list invoke: {e}");
            }
        }
        self.refresh();
    }

    fn toggle_pin(&mut self, id: &str) {
        if let Some(at) = self.pinned.iter().position(|pin| pin.id.eq_ignore_ascii_case(id)) {
            self.pinned.remove(at);
        } else if let Some(item) = self.items.iter().find(|item| item.app.id.eq_ignore_ascii_case(id)) {
            self.pinned.push(AppEntry {
                id: item.app.id.clone(),
                name: item.app.name.clone(),
                aliases: item.app.aliases.clone(),
                path: item.app.path.clone(),
            });
        }
        self.save_pins();
    }

    fn save_pins(&mut self) {
        let pins: Vec<_> = self
            .pinned
            .iter()
            .map(|app| pins::Pin {
                id: app.id.clone(),
                name: app.name.clone(),
                path: app.path.clone(),
            })
            .collect();
        if let Err(error) = pins::save(&crate::util::data_dir().join("dock-pins.toml"), &pins) {
            eprintln!("Dock pins: {error}");
            self.pinned = load_pins();
        }
        self.update_pins();
    }
}

fn load_pins() -> Vec<AppEntry> {
    pins::load(&crate::util::data_dir().join("dock-pins.toml"))
        .into_iter()
        .map(|pin| AppEntry {
            id: pin.id,
            name: pin.name,
            aliases: Vec::new(),
            path: pin.path,
        })
        .collect()
}

fn window_aumid(hwnd: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        // PKEY_AppUserModel_ID, defined here to avoid an unrelated storage feature.
        let key = PROPERTYKEY {
            fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
            pid: 5,
        };
        let mut value = store.GetValue(&key).ok()?;
        let result = PropVariantToStringAlloc(&value);
        let _ = PropVariantClear(&mut value);
        let ptr = result.ok()?;
        let text = ptr.to_string().ok();
        CoTaskMemFree(Some(ptr.0.cast()));
        text.filter(|text| !text.is_empty())
    }
}

/// The screen under the pointer, if the pointer is within its width.
fn cursor_monitor(cursor: POINT) -> Option<RECT> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let found = unsafe { GetMonitorInfoW(MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST), &mut info) }.as_bool();
    let monitor = info.rcMonitor;
    (found && (monitor.left..monitor.right).contains(&cursor.x)).then_some(monitor)
}

/// The dock's screen: the chosen one, even before the hidden dock first moves
/// there, or the one its window is on.
fn dock_monitor(dock: HWND) -> HMONITOR {
    match fixed_screen() {
        // SAFETY: MonitorFromRect / MonitorFromWindow only inspect monitor topology.
        Some(bounds) => unsafe { MonitorFromRect(&bounds, MONITOR_DEFAULTTONEAREST) },
        None => unsafe { MonitorFromWindow(dock, MONITOR_DEFAULTTONEAREST) },
    }
}

fn fullscreen_foreground(dock: HWND) -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid()
            || hwnd == dock
            || IsIconic(hwnd).as_bool()
            || MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) != dock_monitor(dock)
        {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() {
            return false;
        }
        let mut class = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut class);
        if matches!(
            String::from_utf16_lossy(&class[..len as usize]).as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "LeanShellDesktop"
        ) {
            return false;
        }
        let mut rect = RECT::default();
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetWindowRect(hwnd, &mut rect).is_err()
            || !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info).as_bool()
        {
            return false;
        }
        let covers = rect.left <= info.rcMonitor.left
            && rect.top <= info.rcMonitor.top
            && rect.right >= info.rcMonitor.right
            && rect.bottom >= info.rcMonitor.bottom;
        // Maximized windows have resize borders outside the monitor; don't
        // treat those as fullscreen. Some apps go fullscreen from maximized,
        // though: that shows when the window fills the monitor exactly while
        // the work area, and so a plain maximize, stops short of it.
        covers && (!IsZoomed(hwnd).as_bool() || (rect == info.rcMonitor && info.rcWork != info.rcMonitor))
    }
}

unsafe extern "system" fn window_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        EVENT_TARGET.with(|target| unsafe {
            let target_hwnd = target.get();
            if !target_hwnd.is_invalid() {
                let _ = PostMessageW(
                    Some(target_hwnd),
                    WM_FOREGROUND_CHANGED,
                    WPARAM(0),
                    LPARAM(hwnd.0 as isize),
                );
            }
        });
        return;
    }
    if !matches!(
        event,
        EVENT_OBJECT_DESTROY
            | EVENT_OBJECT_SHOW
            | EVENT_OBJECT_HIDE
            | EVENT_OBJECT_NAMECHANGE
            | EVENT_OBJECT_CLOAKED
            | EVENT_OBJECT_UNCLOAKED
    ) || object != OBJID_WINDOW.0
        || child != 0
        || hwnd.is_invalid()
    {
        return;
    }
    if event != EVENT_OBJECT_DESTROY && unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd {
        return;
    }
    EVENT_TARGET.with(|target| unsafe {
        let hwnd = target.get();
        if !hwnd.is_invalid() {
            let _ = PostMessageW(Some(hwnd), WM_REFRESH, WPARAM(0), LPARAM(0));
            if matches!(event, EVENT_OBJECT_DESTROY | EVENT_OBJECT_HIDE) {
                let _ = PostMessageW(Some(hwnd), WM_EXPLORER_REAP_CHECK, WPARAM(0), LPARAM(0));
            }
        }
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lp.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        if msg == WM_NCACTIVATE {
            return DefWindowProcW(hwnd, msg, WPARAM(1), LPARAM(-1));
        }
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        if msg == WM_NCCALCSIZE && wp.0 != 0 {
            return LRESULT(0);
        }
        if msg == WM_NCHITTEST {
            return LRESULT(HTCLIENT as isize);
        }
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<State>;
        if !pointer.is_null()
            && let Ok(mut s) = (*pointer).try_borrow_mut()
        {
            match msg {
                WM_SETTINGCHANGE | WM_POWERBROADCAST | WM_THEMECHANGED => {
                    let dark = s.dark;
                    let (backdrop, tint) = (s.backdrop, s.tint);
                    s.apply_material(dark, backdrop, tint);
                    if msg == WM_POWERBROADCAST {
                        s.update_status();
                    }
                }
                WM_TIMECHANGE => {
                    s.update_status();
                    arm_clock(hwnd);
                }
                WM_DOCK_STATUS => {
                    s.update_status();
                    return LRESULT(0);
                }
                WM_TIMER if wp.0 == CLOCK_TIMER => {
                    s.update_status();
                    arm_clock(hwnd);
                    return LRESULT(0);
                }
                WM_ARTWORK => {
                    // Artwork never changes geometry or the selected monitor.
                    s.artwork.drain();
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
                WM_REFRESH => {
                    if !s.scheduled {
                        s.scheduled = SetTimer(Some(hwnd), REFRESH_TIMER, 100, None) != 0;
                    }
                    return LRESULT(0);
                }
                WM_FOREGROUND_CHANGED => {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    if s.owner != hwnd {
                        let _ = PostMessageW(Some(s.owner), WM_FOREGROUND_CHANGED, wp, lp);
                    }
                    return LRESULT(0);
                }
                WM_TIMER if wp.0 == POLL_TIMER => {
                    s.poll();
                    return LRESULT(0);
                }
                WM_INPUT => {
                    s.wake();
                    // Windows frees the input data in DefWindowProc.
                    return DefWindowProcW(hwnd, msg, wp, lp);
                }
                WM_TIMER if wp.0 == SLIDE_TIMER => {
                    s.step_slide();
                    return LRESULT(0);
                }
                WM_TIMER if wp.0 == HOVER_TIMER => {
                    s.step_hover();
                    return LRESULT(0);
                }
                WM_TIMER if wp.0 == TIP_TIMER => {
                    s.show_tip();
                    return LRESULT(0);
                }
                WM_TIMER if wp.0 == DESKTOP_TIMER => {
                    let _ = KillTimer(Some(hwnd), DESKTOP_TIMER);
                    if s.desktop_pill.take().is_some() && s.volume_pill.is_none() {
                        let _ = ShowWindow(s.tip, SW_HIDE);
                    }
                    return LRESULT(0);
                }
                WM_TIMER if wp.0 == VOLUME_OSD_TIMER => {
                    let _ = KillTimer(Some(hwnd), VOLUME_OSD_TIMER);
                    if s.volume_pill.take().is_some() && s.desktop_pill.is_none() {
                        let _ = ShowWindow(s.tip, SW_HIDE);
                    }
                    return LRESULT(0);
                }
                WM_EXPLORER_REAP_CHECK => {
                    if s.owner != hwnd {
                        let _ = PostMessageW(Some(s.owner), WM_EXPLORER_REAP_CHECK, WPARAM(0), LPARAM(0));
                    }
                    return LRESULT(0);
                }
                WM_TIMER if wp.0 == WINDOWS_TIMER => {
                    s.prefetch_jump_list();
                    s.show_windows();
                    return LRESULT(0);
                }
                WM_TIMER if wp.0 == WINDOWS_HIDE_TIMER => {
                    let _ = KillTimer(Some(hwnd), WINDOWS_HIDE_TIMER);
                    let mut cursor = POINT::default();
                    let _ = GetCursorPos(&mut cursor);
                    let over = |window: HWND| {
                        let mut rect = RECT::default();
                        GetWindowRect(window, &mut rect).is_ok()
                            && (rect.left..rect.right).contains(&cursor.x)
                            && (rect.top..rect.bottom).contains(&cursor.y)
                    };
                    if !over(s.hwnd) && !over(s.windows) {
                        s.hide_windows();
                    }
                    return LRESULT(0);
                }
                WM_TRAY_CHANGED => {
                    s.sync_tray();
                    return LRESULT(0);
                }
                WM_TIMER if wp.0 == REFRESH_TIMER => {
                    let _ = KillTimer(Some(hwnd), REFRESH_TIMER);
                    s.scheduled = false;
                    s.refresh();
                    let _ = PostMessageW(Some(s.owner), WM_WM_ACTION, WPARAM(3), LPARAM(0));
                    return LRESULT(0);
                }
                WM_DPICHANGED | WM_DISPLAYCHANGE => {
                    if msg == WM_DISPLAYCHANGE {
                        s.edge_previous = None;
                        s.edge_held = None;
                        s.resolve_screen();
                    }
                    let _ = PostMessageW(Some(hwnd), WM_REFRESH, WPARAM(0), LPARAM(0));
                    return LRESULT(0);
                }
                WM_MOUSEMOVE => {
                    let hover = s.hit(lp);
                    let hover_part = s.hit_part(lp);
                    if s.hover != hover || s.hover_part != hover_part {
                        s.hover = hover;
                        s.animate_hover();
                        s.hover_part = hover_part;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    s.hover_tip(match hover_part {
                        Some(logic::Part::Chevron) => Some(tray::Tip::Chevron),
                        Some(logic::Part::Tray(i)) => Some(tray::Tip::Inline(i)),
                        _ => None,
                    });
                    s.hover_windows(if hover_part.is_none() { hover } else { None });
                    let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    });
                    return LRESULT(0);
                }
                WM_MOUSELEAVE => {
                    s.hover = None;
                    s.animate_hover();
                    s.hover_part = None;
                    s.hover_tip(None);
                    s.leave_windows();
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
                WM_LBUTTONUP | WM_MBUTTONUP => {
                    // The dock never takes the focus, so the flyout can't see this click.
                    if s.hit_part(lp) != Some(logic::Part::Chevron) {
                        s.close_flyout();
                    }
                    s.hide_windows();
                    if let Some(index) = s.hit(lp) {
                        s.click(index, msg == WM_MBUTTONUP);
                    } else if let Some(part) = s.hit_part(lp)
                        && msg == WM_LBUTTONUP
                    {
                        s.click_part(part);
                    }
                    return LRESULT(0);
                }
                WM_RBUTTONUP => {
                    s.close_flyout();
                    s.hide_windows();
                    if let Some(index) = s.hit(lp) {
                        s.menu(index);
                    } else {
                        match s.hit_part(lp) {
                            Some(logic::Part::Volume) => {
                                if let Err(error) = crate::launch::open("ms-settings:sound") {
                                    eprintln!("Dock sound settings: {error}");
                                }
                            }
                            Some(logic::Part::Chevron) => s.panel_menu(),
                            Some(logic::Part::Tray(position)) => s.click_inline(position, Action::Menu),
                            _ => s.panel_menu(),
                        }
                    }
                    return LRESULT(0);
                }
                WM_MOUSEWHEEL => {
                    s.hide_windows();
                    let delta = (wp.0 >> 16) as i16;
                    // Wheel messages carry screen coordinates.
                    let mut point = POINT {
                        x: (lp.0 as i16).into(),
                        y: ((lp.0 >> 16) as i16).into(),
                    };
                    let _ = ScreenToClient(hwnd, &mut point);
                    let client = LPARAM(((point.y as u16 as isize) << 16) | point.x as u16 as isize);
                    if s.hit_part(client) == Some(logic::Part::Volume) {
                        s.wheel_volume(delta.into());
                        return LRESULT(0);
                    }
                    // Shift scrolls the apps when more run than fit.
                    if GetKeyState(VK_SHIFT.0 as i32) >= 0 {
                        s.wheel_desktops(delta.into());
                        return LRESULT(0);
                    }
                    let previous = s.scroll;
                    s.scroll = if delta < 0 {
                        (s.scroll + 1).min(s.items.len().saturating_sub(s.capacity))
                    } else {
                        s.scroll.saturating_sub(1)
                    };
                    if s.scroll != previous {
                        s.prepare_visible_artwork();
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    return LRESULT(0);
                }
                WM_MOUSEHWHEEL => {
                    s.hide_windows();
                    // Positive is a swipe toward the right.
                    s.wheel_desktops(-i32::from((wp.0 >> 16) as i16));
                    return LRESULT(0);
                }
                WM_PAINT => {
                    let mut paint = PAINTSTRUCT::default();
                    let _ = BeginPaint(hwnd, &mut paint);
                    if let Err(error) = s.paint(None) {
                        eprintln!("Dock paint: {error}");
                    }
                    let _ = EndPaint(hwnd, &paint);
                    return LRESULT(0);
                }
                WM_CLOSE => {
                    s.hide_windows();
                    s.stop_slide();
                    s.visible = false;
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    return LRESULT(0);
                }
                WM_NCDESTROY => {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

/// The flyout and the tooltip, which share the dock's state.
unsafe extern "system" fn popup_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lp.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        if msg == WM_NCCALCSIZE && wp.0 != 0 {
            return LRESULT(0);
        }
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<State>;
        let Some(cell) = pointer.as_ref() else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        let tip = cell.try_borrow().is_ok_and(|s| s.tip == hwnd);
        if tip {
            // The tooltip never takes the pointer or the focus.
            match msg {
                WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
                WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
                _ => {}
            }
        } else if msg == WM_NCHITTEST {
            return LRESULT(HTCLIENT as isize);
        }
        let windows = cell.try_borrow().is_ok_and(|s| s.windows == hwnd);
        if windows {
            match msg {
                // Clicks land here, but the list never takes the focus.
                WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
                WM_MOUSEMOVE => {
                    let Ok(mut s) = cell.try_borrow_mut() else {
                        return DefWindowProcW(hwnd, msg, wp, lp);
                    };
                    s.away = 0;
                    let _ = KillTimer(Some(s.hwnd), WINDOWS_HIDE_TIMER);
                    let hover = s.windows_hit(lp);
                    if s.windows_hover != hover {
                        s.windows_hover = hover;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    });
                    return LRESULT(0);
                }
                WM_MOUSELEAVE => {
                    let Ok(mut s) = cell.try_borrow_mut() else {
                        return DefWindowProcW(hwnd, msg, wp, lp);
                    };
                    s.leave_windows();
                    return LRESULT(0);
                }
                WM_LBUTTONUP | WM_MBUTTONUP => {
                    let Ok(mut s) = cell.try_borrow_mut() else {
                        return DefWindowProcW(hwnd, msg, wp, lp);
                    };
                    if let Some(row) = s.windows_hit(lp) {
                        if let Some(target) = s.windows_page.target(row) {
                            s.hide_windows();
                            let result = if msg == WM_MBUTTONUP {
                                open_windows::close(target)
                            } else {
                                open_windows::focus(target)
                            };
                            if let Err(error) = result {
                                eprintln!("Dock window: {error}");
                            }
                        } else if msg == WM_LBUTTONUP
                            && let Some(slot) = s.windows_slot
                            && s.windows_page.advance(row)
                        {
                            s.layout_windows(slot);
                        }
                    }
                    return LRESULT(0);
                }
                WM_MOUSEWHEEL => {
                    let Ok(mut s) = cell.try_borrow_mut() else {
                        return DefWindowProcW(hwnd, msg, wp, lp);
                    };
                    if let Some(slot) = s.windows_slot
                        && s.windows_page.scroll((wp.0 >> 16) as i16)
                    {
                        s.windows_hover = None;
                        s.layout_windows(slot);
                    }
                    return LRESULT(0);
                }
                WM_PAINT => {
                    let Ok(mut s) = cell.try_borrow_mut() else {
                        return DefWindowProcW(hwnd, msg, wp, lp);
                    };
                    let mut paint = PAINTSTRUCT::default();
                    let _ = BeginPaint(hwnd, &mut paint);
                    let State {
                        windows_renderer,
                        palette,
                        dpi,
                        windows_page,
                        windows_hover,
                        ..
                    } = &mut *s;
                    if let Err(error) =
                        windows_renderer.draw_windows(hwnd, *dpi, palette, &windows_page.rows, *windows_hover)
                    {
                        eprintln!("Dock window list: {error}");
                    }
                    let _ = EndPaint(hwnd, &paint);
                    return LRESULT(0);
                }
                _ => return DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
        let Ok(mut s) = cell.try_borrow_mut() else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        let scale = s.dpi as f32 / 96.0;
        let cell_at = |s: &State, lp: LPARAM| {
            s.flyout_grid
                .hit((lp.0 as i16) as f32 / scale, ((lp.0 >> 16) as i16) as f32 / scale)
        };
        match msg {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut paint);
                let State {
                    tray,
                    hidden,
                    palette,
                    dpi,
                    flyout_hover,
                    flyout_grid,
                    flyout_renderer,
                    tip_renderer,
                    tip_text,
                    desktop_pill,
                    volume_pill,
                    ..
                } = &mut *s;
                let result = if let Some((percent, muted)) = (*volume_pill).filter(|_| tip) {
                    tip_renderer.draw_volume_osd(hwnd, *dpi, palette, percent, muted)
                } else if let Some(pill) = desktop_pill.as_ref().filter(|_| tip) {
                    tip_renderer.draw_desktops(
                        hwnd,
                        *dpi,
                        palette,
                        (pill.current, pill.names.len()),
                        &pill.names[pill.current],
                    )
                } else if tip {
                    tip_renderer.draw_tip(hwnd, *dpi, palette, tip_text)
                } else {
                    flyout_renderer.draw_flyout(
                        hwnd,
                        &render::FlyoutFrame {
                            dpi: *dpi,
                            palette,
                            tray,
                            hidden: flyout_grid.visible(hidden),
                            grid: *flyout_grid,
                            hover: *flyout_hover,
                        },
                    )
                };
                if let Err(error) = result {
                    eprintln!("Dock popup paint: {error}");
                }
                let _ = EndPaint(hwnd, &paint);
                return LRESULT(0);
            }
            _ if tip => {}
            WM_MOUSEMOVE => {
                let hover = match cell_at(&s, lp) {
                    Some(tray_page::Hit::Icon(i)) => Some(i),
                    _ => None,
                };
                if s.flyout_hover != hover {
                    s.flyout_hover = hover;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                s.hover_tip(hover.map(tray::Tip::Flyout));
                let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                });
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                s.flyout_hover = None;
                s.hover_tip(None);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return LRESULT(0);
            }
            // Like the taskbar's overflow, the flyout closes once an icon is used.
            WM_LBUTTONUP | WM_RBUTTONUP => {
                let hit = cell_at(&s, lp);
                if msg == WM_LBUTTONUP && hit == Some(tray_page::Hit::Next) && s.flyout_grid.step(true) {
                    s.flyout_page_changed();
                } else if let Some(tray_page::Hit::Icon(position)) = hit
                    && let Some(&index) = s.flyout_grid.visible(&s.hidden).get(position)
                {
                    let rect = s.cell_rect(position);
                    let center = POINT {
                        x: (rect.left + rect.right) / 2,
                        y: (rect.top + rect.bottom) / 2,
                    };
                    s.close_flyout();
                    let action = if msg == WM_LBUTTONUP {
                        Action::Click
                    } else {
                        Action::Menu
                    };
                    s.click_tray(index, action, center);
                }
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                if s.flyout_grid.scroll((wp.0 >> 16) as i16) {
                    s.flyout_page_changed();
                }
                return LRESULT(0);
            }
            WM_KEYDOWN if wp.0 == VK_NEXT.0 as usize || wp.0 == VK_PRIOR.0 as usize => {
                if s.flyout_grid.step(wp.0 == VK_NEXT.0 as usize) {
                    s.flyout_page_changed();
                }
                return LRESULT(0);
            }
            WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => {
                s.close_flyout();
                return LRESULT(0);
            }
            // Closing within activation changes can reenter; close afterwards.
            WM_ACTIVATE if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE => {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE_FLYOUT, WPARAM(0), LPARAM(0));
            }
            WM_CLOSE_FLYOUT => {
                // A held demo flyout stays for its screenshot.
                if !s.held && GetForegroundWindow() != hwnd {
                    s.close_flyout();
                }
                return LRESULT(0);
            }
            WM_CLOSE => {
                s.close_flyout();
                return LRESULT(0);
            }
            _ => {}
        }
        drop(s);
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

/// Whether Windows offers End task on the taskbar: Settings > System > For
/// developers > End task. Off for most people, so the dock hides it too.
fn end_task_enabled() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let mut value = 0u32;
    let mut size = 4u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\TaskbarDeveloperSettings"),
            w!("TaskbarEndTask"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
        .is_ok()
            && value == 1
    }
}
