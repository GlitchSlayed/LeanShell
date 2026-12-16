//! One outstanding worker wake-up, carrying the union of requested reads.
//! A pending narrow surface update must never swallow a full launcher refresh.

use std::sync::atomic::{AtomicU16, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sources(u16);

impl Sources {
    pub const APPEARANCE: Self = Self(1 << 0);
    pub const WIFI: Self = Self(1 << 1);
    pub const BLUETOOTH: Self = Self(1 << 2);
    pub const AUDIO: Self = Self(1 << 3);
    pub const MEDIA: Self = Self(1 << 4);
    pub const BATTERY: Self = Self(1 << 5);
    pub const WINDOWS: Self = Self(1 << 6);
    pub const MIXER: Self = Self(1 << 7);
    pub const OUTPUTS: Self = Self(1 << 8);
    pub const ALL: Self = Self((1 << 9) - 1);

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn include(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

#[derive(Default)]
pub struct Pending(AtomicU16);

impl Pending {
    /// True only when the caller needs to enqueue a new wake-up.
    pub fn request(&self, sources: Sources) -> bool {
        !sources.is_empty() && self.0.fetch_or(sources.0, Ordering::AcqRel) == 0
    }

    /// Release the queue slot before reading. An overlapping request is
    /// either in this batch or schedules the next one, never lost.
    pub fn take(&self) -> Sources {
        Sources(self.0.swap(0, Ordering::AcqRel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ordered_pair_coalesces_without_losing_a_source() {
        let pending = Pending::default();
        for a in 0..=Sources::ALL.0 {
            for b in 0..=Sources::ALL.0 {
                assert_eq!(pending.request(Sources(a)), a != 0);
                assert_eq!(pending.request(Sources(b)), a == 0 && b != 0);
                let mut expected = Sources(a);
                expected.include(Sources(b));
                assert_eq!(pending.take(), expected);
                assert!(pending.take().is_empty());
            }
        }
    }

    #[test]
    fn simultaneous_sources_queue_one_wake_then_allow_a_follow_up() {
        let pending = Pending::default();
        let sources = [
            Sources::WIFI,
            Sources::BLUETOOTH,
            Sources::AUDIO,
            Sources::MEDIA,
            Sources::BATTERY,
            Sources::WINDOWS,
            Sources::MIXER,
            Sources::OUTPUTS,
            Sources::APPEARANCE,
        ];
        let wakes = std::thread::scope(|scope| {
            let pending = &pending;
            let jobs = sources.map(|source| scope.spawn(move || pending.request(source)));
            jobs.into_iter()
                .map(|job| job.join().expect("worker"))
                .filter(|wake| *wake)
                .count()
        });
        assert_eq!(wakes, 1);
        assert_eq!(pending.take(), Sources::ALL);
        assert!(pending.request(Sources::MIXER));
        assert!(!pending.request(Sources::ALL));
        assert_eq!(pending.take(), Sources::ALL);
    }
}
