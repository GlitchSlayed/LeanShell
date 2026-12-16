//! Thread-bound lifetime for workers that use both COM and Windows Runtime.
//! Keep the UI's single-threaded OLE and consent lifetimes separate.

use std::{marker::PhantomData, rc::Rc};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

use super::{Command, Drill};

#[must_use = "keep the Windows Runtime alive for the worker's API calls"]
pub(crate) struct Runtime(PhantomData<Rc<()>>);

impl Runtime {
    pub(crate) fn enter() -> windows::core::Result<Self> {
        // SAFETY: this call enters the current worker thread. A new guard
        // owns exactly one successful entry, including a nested S_FALSE.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self(PhantomData))
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: Runtime cannot be sent or cloned; this releases one
        // successful initialization on the same thread, including on unwind.
        unsafe { RoUninitialize() };
    }
}

/// Even if the worker cannot enter an apartment, keep its queue draining
/// and acknowledge requests. Otherwise optimistic UI state would never settle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Providers {
    WinRt,
    ComOnly,
    Win32Only,
}

impl Providers {
    pub(super) fn com(self) -> bool {
        self != Self::Win32Only
    }

    pub(super) fn winrt(self) -> bool {
        self == Self::WinRt
    }

    pub(super) fn accepts(self, command: &Command) -> bool {
        match command {
            Command::WifiPower(_) | Command::BluetoothPower(_) | Command::Media(_) => self.winrt(),
            Command::Volume(_) | Command::Mute(_) | Command::AppVolume { .. } | Command::Output(_) => self.com(),
            _ => true,
        }
    }

    pub(super) fn supports(self, drill: Drill) -> bool {
        match drill {
            Drill::AudioOutputs => self.com(),
            Drill::BluetoothDevices | Drill::WifiNetworks => self.winrt(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_runtime_keeps_native_controls_and_only_available_device_actions() {
        for p in [Providers::WinRt, Providers::ComOnly, Providers::Win32Only] {
            assert!(
                p.accepts(&Command::FocusWindow(crate::commands::open_windows::WindowId::fixture(
                    1
                )))
            );
            assert_eq!(p.supports(Drill::WifiNetworks), p == Providers::WinRt);
            assert_eq!(p.supports(Drill::BluetoothDevices), p == Providers::WinRt);
            assert_eq!(p.supports(Drill::AudioOutputs), p != Providers::Win32Only);
            for cmd in [
                Command::Volume(55),
                Command::Mute(true),
                Command::AppVolume { pid: 1, percent: 25 },
                Command::Output("device".into()),
            ] {
                assert_eq!(p.accepts(&cmd), p != Providers::Win32Only);
            }
            for cmd in [
                Command::WifiPower(false),
                Command::BluetoothPower(true),
                Command::Media(super::super::media::Control::Pause),
            ] {
                assert_eq!(p.accepts(&cmd), p == Providers::WinRt);
            }
        }
    }
}
