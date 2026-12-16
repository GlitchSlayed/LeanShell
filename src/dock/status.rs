//! Localized labels and device status. A Core Audio callback need not
//! query the wall clock or wake the battery provider.

use crate::commands::{audio, battery};
use windows::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::core::{PCWSTR, w};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Refresh {
    /// Reveal, resume and the minute fallback for missing device notifications.
    All,
    /// Local time, locale or regional format changed.
    Clock,
    /// Speaker controls or a Core Audio callback.
    Volume,
}

#[derive(Default)]
pub struct Status {
    pub time: String,
    pub date: String,
    pub battery: Option<battery::State>,
    pub volume: Option<Volume>,
    formatted_day: Option<[u16; 3]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Volume {
    pub percent: u32,
    pub muted: bool,
}

pub fn read() -> Status {
    let mut status = Status::default();
    status.refresh(Refresh::All);
    status
}

impl Status {
    /// True only if something drawn on the dock may have changed.
    pub(super) fn refresh(&mut self, what: Refresh) -> bool {
        let mut changed = false;
        if what != Refresh::Clock {
            let volume = audio::level().map(|(percent, muted)| Volume { percent, muted });
            changed = volume != self.volume;
            self.volume = volume;
        }
        if what == Refresh::All {
            let battery = battery::state();
            changed |= battery != self.battery;
            self.battery = battery;
        }
        if what != Refresh::Volume {
            changed |= self.clock(what == Refresh::Clock);
        }
        changed
    }

    fn clock(&mut self, force_date: bool) -> bool {
        // SAFETY: GetLocalTime returns a local SYSTEMTIME value by copy.
        let now = unsafe { GetLocalTime() };
        let mut buffer = [0u16; 64];
        // SAFETY: Both local buffers outlive this call. The null arguments
        // request the user's locale and time format, without seconds.
        let len = unsafe {
            GetTimeFormatEx(
                PCWSTR::null(),
                TIME_NOSECONDS,
                Some(&now),
                PCWSTR::null(),
                Some(&mut buffer),
            )
        };
        let mut changed = label(
            &mut self.time,
            &buffer,
            len,
            format_args!("{:02}:{:02}", now.wHour, now.wMinute),
        );
        let day = [now.wYear, now.wMonth, now.wDay];
        if force_date || self.formatted_day != Some(day) {
            // SAFETY: The day is local, the format is static and the binding
            // bounds the write by the length of this stack buffer.
            let len = unsafe {
                GetDateFormatEx(
                    PCWSTR::null(),
                    Default::default(),
                    Some(&now),
                    w!("ddd d MMM"),
                    Some(&mut buffer),
                    PCWSTR::null(),
                )
            };
            changed |= label(
                &mut self.date,
                &buffer,
                len,
                format_args!("{:04}-{:02}-{:02}", day[0], day[1], day[2]),
            );
            // Retry a failed localization on the next tick.
            self.formatted_day = (len > 1 && len as usize <= buffer.len()).then_some(day);
        }
        changed
    }

    pub(super) fn devices(&self) -> (bool, bool) {
        (self.volume.is_some(), self.battery.is_some())
    }

    /// `tray` is the number of inline notification icons, if the dock hosts them.
    pub fn parts(&self, tray: Option<usize>) -> super::logic::Parts {
        let (volume, battery) = self.devices();
        super::logic::parts(tray, volume, battery)
    }
}

/// Both format APIs include the terminating NUL in their successful count.
fn label(out: &mut String, buffer: &[u16], len: i32, fallback: std::fmt::Arguments<'_>) -> bool {
    if len <= 1 || len as usize > buffer.len() {
        leanshell_render::text::compose(out, fallback);
        return true;
    }
    let source = &buffer[..len as usize - 1];
    if out.encode_utf16().eq(source.iter().copied()) {
        return false;
    }
    out.clear();
    out.extend(char::decode_utf16(source.iter().copied()).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)));
    true
}

#[cfg(test)]
mod tests {
    use super::label;

    #[test]
    fn labels_reuse_storage_and_fail_to_numeric_text() {
        let mut out = String::with_capacity(32);
        let original = out.as_ptr();
        let wide: Vec<u16> = "أحد 7 🗓\0".encode_utf16().collect();
        let n = wide.len() as i32;
        assert!(label(&mut out, &wide, n, format_args!("?")));
        assert_eq!(out, "أحد 7 🗓");
        assert!(!label(&mut out, &wide, n, format_args!("?")));
        for bad in [i32::MIN, 0, 1, n + 1] {
            assert!(label(&mut out, &wide, bad, format_args!("17:20")));
            assert_eq!(out, "17:20");
        }
        assert_eq!(original, out.as_ptr());
    }
}
