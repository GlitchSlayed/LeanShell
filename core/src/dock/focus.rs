//! A local focus interval. Times are elapsed milliseconds, never wall
//! clock readings. Late or duplicated UI events cannot add or lose time.

const MINUTE: u64 = 60_000;
const PRESET: u64 = 25 * MINUTE;
const LIMIT: u64 = 180 * MINUTE;
const STEP: i64 = 5 * MINUTE as i64;
const NOTCH: i32 = 120;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Idle,
    Until(u64),
    Paused(u64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Readout {
    #[default]
    Idle,
    Running(u16),
    Paused(u16),
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Start,
    Pause,
    Resume,
    Clear,
    Wheel(i16),
}

#[derive(Default)]
pub struct FocusTimer {
    state: State,
    travel: i32,
}

impl FocusTimer {
    fn remaining(&self, now: u64) -> u64 {
        match self.state {
            State::Idle => 0,
            State::Until(end) => end.saturating_sub(now).min(LIMIT),
            State::Paused(left) => left,
        }
    }

    pub fn readout(&self, now: u64) -> Readout {
        let minutes = self.remaining(now).div_ceil(MINUTE) as u16;
        match self.state {
            State::Idle => Readout::Idle,
            State::Until(_) if minutes == 0 => Readout::Done,
            State::Until(_) => Readout::Running(minutes),
            State::Paused(_) => Readout::Paused(minutes),
        }
    }

    /// Delay until the visible number changes or the timer expires.
    /// Other states need no scheduled work.
    pub fn next_change_ms(&self, now: u64) -> Option<u32> {
        let left = self.remaining(now);
        (matches!(self.state, State::Until(_)) && left != 0).then(|| ((left - 1) % MINUTE + 1) as u32)
    }

    pub fn clear_wheel(&mut self) {
        self.travel = 0;
    }

    /// True when a deadline or the display may have changed.
    pub fn apply(&mut self, now: u64, action: Action) -> bool {
        let old = self.state;
        if !matches!(action, Action::Wheel(_)) {
            self.clear_wheel();
        }
        let left = self.remaining(now);
        self.state = match action {
            Action::Start if left == 0 => State::Until(now.saturating_add(PRESET)),
            Action::Pause if matches!(old, State::Until(_)) && left > 0 => State::Paused(left),
            Action::Resume if matches!(old, State::Paused(_)) => State::Until(now.saturating_add(left)),
            Action::Clear => State::Idle,
            Action::Wheel(delta) => {
                self.travel += i32::from(delta);
                let steps = self.travel / NOTCH;
                self.travel %= NOTCH;
                if steps == 0 {
                    return false;
                }
                // Keep the partial minute already completed. Editing a
                // paused timer does not silently resume it.
                let adjusted = left.saturating_add_signed(i64::from(steps) * STEP).min(LIMIT);
                match adjusted {
                    0 => State::Idle,
                    _ if matches!(old, State::Paused(_)) => State::Paused(adjusted),
                    _ => State::Until(now.saturating_add(adjusted)),
                }
            }
            _ => old,
        };
        self.state != old
    }
}

#[cfg(test)]
mod tests {
    use super::{Action::*, FocusTimer, LIMIT, MINUTE, PRESET, Readout};

    #[test]
    fn a_focus_session_arms_only_the_visible_transitions() {
        let mut timer = FocusTimer::default();
        let start = 94_253;
        assert_eq!(timer.readout(start), Readout::Idle);
        assert_eq!(timer.next_change_ms(start), None);
        assert!(timer.apply(start, Start));
        let mut now = start;
        for n in (1..=25).rev() {
            assert_eq!(timer.readout(now), Readout::Running(n));
            assert_eq!(timer.next_change_ms(now), Some(60_000));
            now += MINUTE;
        }
        assert_eq!(now, start + PRESET);
        assert_eq!(timer.readout(now), Readout::Done);
        assert_eq!(timer.next_change_ms(now), None);
        assert!(!timer.apply(now, Pause));
        assert!(timer.apply(now, Clear));
        assert_eq!(timer.next_change_ms(now), None);
    }

    #[test]
    fn partial_minutes_survive_adjustment_pause_and_resume() {
        let mut timer = FocusTimer::default();
        timer.apply(0, Start);
        timer.apply(47_701, Wheel(120));
        assert_eq!(timer.remaining(47_701), 30 * MINUTE - 47_701);
        timer.apply(48_056, Pause);
        let now = 99_999_999;
        assert_eq!(timer.next_change_ms(now), None);
        assert_eq!(timer.readout(now), Readout::Paused(30));
        timer.apply(now, Wheel(-240));
        assert_eq!(timer.readout(now), Readout::Paused(20));
        assert_eq!(timer.next_change_ms(now), None);
        timer.apply(now, Resume);
        assert_eq!(timer.next_change_ms(now), Some(11_944));
        assert_eq!(timer.readout(now + 11_944), Readout::Running(19));
        assert_eq!(timer.readout(now + 20 * MINUTE), Readout::Done);
    }

    #[test]
    fn wheel_gestures_are_bounded_and_isolated() {
        let mut timer = FocusTimer::default();
        assert!(!timer.apply(100, Wheel(-120)));
        assert!(!timer.apply(110, Wheel(80)));
        timer.clear_wheel();
        assert!(!timer.apply(115, Wheel(40)));
        assert!(timer.apply(120, Wheel(80)));
        assert_eq!(timer.readout(120), Readout::Running(5));
        assert!(timer.apply(180, Wheel(i16::MAX)));
        assert_eq!(timer.remaining(180), LIMIT);
        assert!(timer.apply(181, Wheel(i16::MIN)));
        assert_eq!(timer.readout(181), Readout::Idle);
        assert_eq!(timer.next_change_ms(181), None);
    }

    #[test]
    fn delayed_and_duplicate_ticks_follow_the_deadline() {
        let mut timer = FocusTimer::default();
        timer.apply(0, Start);
        for now in (0..PRESET).step_by(17) {
            let delay = u64::from(timer.next_change_ms(now).unwrap());
            assert!((1..=MINUTE).contains(&delay));
            assert_eq!(timer.readout(now), timer.readout(now + delay - 1));
            assert_ne!(timer.readout(now), timer.readout(now + delay));
        }
        assert_eq!(timer.readout(u64::MAX), Readout::Done);
        assert!(timer.apply(PRESET + 1_234, Start));
        assert_eq!(timer.readout(PRESET + 1_235), Readout::Running(25));
        assert_eq!(timer.next_change_ms(PRESET + 1_235), Some(59_999));
    }
}
