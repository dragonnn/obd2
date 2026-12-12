use ::radio::{SLOT_PERIOD, SYNC_MISSED_SLOTS, SearchEvent, SyncSearch};
use embassy_time::{Duration, Instant};

pub(super) const SEARCH_LENGTH: Duration = SyncSearch::length(SLOT_PERIOD, Duration::MIN);

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
pub enum RadioState {
    Searching,
    WaitingForRetry,
    Synced,
}

pub(super) struct BridgeSync {
    until: Option<Instant>,
    retry_at: Instant,
    expected: Option<(u32, Instant)>,
    confirmed: Option<u32>,
}

impl BridgeSync {
    pub(super) fn new(now: Instant) -> Self {
        let search = SyncSearch::new(now, SLOT_PERIOD, Duration::MIN);
        Self {
            until: Some(search.current_or_next(now).end),
            retry_at: search.retry_at(),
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
                && slot.wrapping_sub(last_confirmed) >= SYNC_MISSED_SLOTS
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

    pub(super) fn state(&self) -> RadioState {
        if self.confirmed.is_some() {
            RadioState::Synced
        } else if self.until.is_some() {
            RadioState::Searching
        } else {
            RadioState::WaitingForRetry
        }
    }

    pub(super) fn next_change(&self, now: Instant) -> Instant {
        self.until.filter(|end| now < *end).unwrap_or(self.retry_at)
    }
}
