use embassy_time::{Duration, Instant};

use crate::SYNC_SEARCH_INTERVAL;

#[derive(Clone, Copy)]
pub struct Window {
    pub start: Instant,
    pub end: Instant,
}

pub struct PeriodicSlots {
    pub first: Instant,
    pub period: Duration,
    pub length: Duration,
}

impl PeriodicSlots {
    pub fn current_or_next(&self, now: Instant) -> Window {
        let mut start = self.first;
        if now >= start {
            let phase = (now - start).as_ticks() % self.period.as_ticks();
            start = now - Duration::from_ticks(phase);
            if now >= start.saturating_add(self.length) {
                start = start.saturating_add(self.period);
            }
        }
        Window {
            start,
            end: start.saturating_add(self.length),
        }
    }
}

/// Two slot periods of discovery, with room for a regular slot between searches.
pub struct SyncSearch {
    windows: PeriodicSlots,
}

impl SyncSearch {
    pub const fn length(slot_period: Duration, guard: Duration) -> Duration {
        Duration::from_ticks(slot_period.as_ticks() * 2 + guard.as_ticks())
    }

    pub fn new(start: Instant, slot_period: Duration, guard: Duration) -> Self {
        let length = Self::length(slot_period, guard);
        Self {
            windows: PeriodicSlots {
                first: start,
                period: SYNC_SEARCH_INTERVAL.max(length + slot_period),
                length,
            },
        }
    }

    pub fn first(&self) -> Instant {
        self.windows.first
    }

    pub fn retry_at(&self) -> Instant {
        self.first().saturating_add(self.windows.period)
    }

    pub fn current_or_next(&self, now: Instant) -> Window {
        self.windows.current_or_next(now)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SearchEvent {
    MissedAck { slot: u32, last_confirmed: u32 },
    Retry,
    TimedOut { retry_in: Duration },
}
