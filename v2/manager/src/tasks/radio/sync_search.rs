use embassy_time::{Duration, Instant};
use types::radio::SYNC_SEARCH_INTERVAL_SECS;

use super::SLOT_PERIOD;

pub(super) const SEARCH_LENGTH: Duration = Duration::from_ticks(SLOT_PERIOD.as_ticks() * 2);
const SEARCH_INTERVAL: Duration = Duration::from_secs(SYNC_SEARCH_INTERVAL_SECS);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SearchEvent {
    MissedAck { slot: u32, last_confirmed: u32 },
    Retry,
    TimedOut { retry_in: Duration },
}

pub(super) struct SyncSearch {
    until: Option<Instant>,
    retry_at: Instant,
    expected: Option<(u32, Instant)>,
    confirmed: Option<u32>,
}

impl SyncSearch {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            until: Some(now + SEARCH_LENGTH),
            retry_at: now + SEARCH_INTERVAL.max(SEARCH_LENGTH + SLOT_PERIOD),
            expected: None,
            confirmed: None,
        }
    }

    pub(super) fn update(&mut self, now: Instant) -> Option<SearchEvent> {
        if let Some((slot, end)) = self.expected
            && now >= end
        {
            self.expected = None;
            if let Some(last_confirmed) = self.confirmed
                && last_confirmed != slot
            {
                *self = Self::new(now);
                return Some(SearchEvent::MissedAck { slot, last_confirmed });
            }
        }
        if now >= self.retry_at {
            *self = Self::new(now);
            return Some(SearchEvent::Retry);
        }
        if self.until.is_some_and(|end| now >= end) {
            self.until = None;
            return Some(SearchEvent::TimedOut { retry_in: self.retry_at - now });
        }
        None
    }

    pub(super) fn expect(&mut self, slot: u32, end: Instant) {
        self.expected = Some((slot, end));
    }

    pub(super) fn confirm(&mut self, slot: u32) -> bool {
        if self.confirmed == Some(slot) {
            return false;
        }
        self.confirmed = Some(slot);
        self.until = None;
        self.retry_at = Instant::MAX;
        true
    }

    pub(super) fn active(&self, now: Instant) -> bool {
        self.until.is_some_and(|end| now < end)
    }

    pub(super) fn next_change(&self, now: Instant) -> Instant {
        self.until.filter(|end| now < *end).unwrap_or(self.retry_at)
    }
}
