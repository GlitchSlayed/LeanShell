//! Local dock timer. No background worker, global shortcut, audio, or
//! persistent user data. Its timer runs only until the next label change.

use leanshell_core::dock::focus::{Action, FocusTimer, Readout};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::WindowsAndMessaging::{AppendMenuW, HMENU, KillTimer, MF_SEPARATOR, MF_STRING, SetTimer};
use windows::core::{PCWSTR, w};

pub(super) const TIMER: usize = 111;
const START: usize = 201;
const PAUSE: usize = 202;
const RESUME: usize = 203;
const CLEAR: usize = 204;

#[derive(Default)]
pub(super) struct Clock {
    timer: FocusTimer,
    pub(super) label: Readout,
}

fn now() -> u64 {
    // SAFETY: GetTickCount64 reads elapsed milliseconds without arguments.
    unsafe { GetTickCount64() }
}

impl Clock {
    pub(super) fn clear_wheel(&mut self) {
        self.timer.clear_wheel();
    }

    pub(super) fn wheel(&mut self, hwnd: HWND, delta: i16) {
        self.change(hwnd, Action::Wheel(delta));
    }

    pub(super) fn append_menu(&self, menu: HMENU) {
        // SAFETY: This is the dock's live popup menu. All labels are static wide strings.
        unsafe {
            match self.label {
                Readout::Idle => {
                    let _ = AppendMenuW(menu, MF_STRING, START, w!("Start 25-minute focus timer"));
                }
                Readout::Running(_) => {
                    let _ = AppendMenuW(menu, MF_STRING, PAUSE, w!("Pause focus timer"));
                    let _ = AppendMenuW(menu, MF_STRING, CLEAR, w!("Cancel focus timer"));
                }
                Readout::Paused(_) => {
                    let _ = AppendMenuW(menu, MF_STRING, RESUME, w!("Resume focus timer"));
                    let _ = AppendMenuW(menu, MF_STRING, CLEAR, w!("Cancel focus timer"));
                }
                Readout::Done => {
                    let _ = AppendMenuW(menu, MF_STRING, START, w!("Start another 25 minutes"));
                    let _ = AppendMenuW(menu, MF_STRING, CLEAR, w!("Dismiss finished timer"));
                }
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }
    }

    pub(super) fn menu_command(&mut self, hwnd: HWND, command: i32) -> bool {
        let action = match command as usize {
            START => Action::Start,
            PAUSE => Action::Pause,
            RESUME => Action::Resume,
            CLEAR => Action::Clear,
            _ => return false,
        };
        self.change(hwnd, action);
        true
    }

    fn change(&mut self, hwnd: HWND, action: Action) {
        let now = now();
        if self.timer.apply(now, action) || self.label != self.timer.readout(now) {
            self.sync(hwnd, now);
        }
    }

    pub(super) fn tick(&mut self, hwnd: HWND) {
        self.sync(hwnd, now());
    }

    /// The existing wall clock also catches up on resume or if Windows
    /// could not arm a timer. Idle and paused clocks do no extra work.
    pub(super) fn catch_up(&mut self, hwnd: HWND) {
        if matches!(self.label, Readout::Running(_)) {
            let now = now();
            if self.label != self.timer.readout(now) {
                self.sync(hwnd, now);
            }
        }
    }

    fn sync(&mut self, hwnd: HWND, now: u64) {
        // SAFETY: All callers run on the owning dock window thread. This
        // timer ID is distinct from the local clock and animation timers.
        unsafe {
            if let Some(delay) = self.timer.next_change_ms(now) {
                if SetTimer(Some(hwnd), TIMER, delay, None) == 0 {
                    let _ = KillTimer(Some(hwnd), TIMER);
                }
            } else {
                let _ = KillTimer(Some(hwnd), TIMER);
            }
            let next = self.timer.readout(now);
            if self.label != next {
                self.label = next;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }
}
