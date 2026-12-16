//! Battery charge for the dock and quick controls.

use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    /// 0 to 100.
    pub percent: u32,
    pub plugged_in: bool,
    /// A full battery or a charge limit can stop charging while still on AC.
    pub charging: bool,
    pub saver: bool,
}

/// `None` if the PC has no battery.
pub fn state() -> Option<State> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: status is valid writable storage for the duration of this call.
    unsafe { GetSystemPowerStatus(&mut status).ok()? };
    decode(status)
}

fn decode(status: SYSTEM_POWER_STATUS) -> Option<State> {
    // 128 means no system battery; 255 means the charge is unknown.
    if status.BatteryFlag & 128 != 0 || status.BatteryLifePercent > 100 {
        return None;
    }
    Some(State {
        percent: status.BatteryLifePercent as u32,
        plugged_in: status.ACLineStatus == 1,
        charging: status.BatteryFlag & 8 != 0,
        saver: status.SystemStatusFlag == 1,
    })
}

#[cfg(test)]
mod tests {
    use super::{SYSTEM_POWER_STATUS, decode};

    #[test]
    fn external_power_is_not_a_charge_indicator() {
        let sample = |flags, percent| {
            decode(SYSTEM_POWER_STATUS {
                BatteryFlag: flags,
                BatteryLifePercent: percent,
                ACLineStatus: 1,
                ..Default::default()
            })
        };
        let full = sample(1, 100).expect("full battery");
        assert!(full.plugged_in);
        assert!(!full.charging);
        assert!(sample(8 | 2, 25).expect("charging battery").charging);
        assert!(sample(128, 0).is_none());
        assert!(sample(255, 75).is_none());
        assert!(sample(8, 255).is_none());
    }
}
