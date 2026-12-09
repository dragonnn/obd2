use embassy_time::{Duration, Instant};
use types::radio::{
    SLOT_LENGTH_SECS, SLOT_PERIOD_SECS, SYNC_GUARD_MS, SYNC_SEARCH_INTERVAL_SECS, SyncBeacon,
    TRAFFIC_LISTEN_SECS,
};

const SLOT_PERIOD: Duration = Duration::from_secs(SLOT_PERIOD_SECS);
const SLOT_LENGTH: Duration = Duration::from_secs(SLOT_LENGTH_SECS);
const SYNC_GUARD: Duration = Duration::from_millis(SYNC_GUARD_MS);
const SYNC_SEARCH_INTERVAL: Duration = Duration::from_secs(SYNC_SEARCH_INTERVAL_SECS);
const SHUTDOWN_LEAD: Duration = Duration::from_secs(30);
const MESSAGE_IDLE: Duration = Duration::from_secs(120);
const TRAFFIC_LISTEN: Duration = Duration::from_secs(TRAFFIC_LISTEN_SECS);

#[derive(Clone, Copy)]
struct Window {
    start: Instant,
    end: Instant,
}

struct PeriodicSlots {
    first: Instant,
    period: Duration,
    length: Duration,
}

impl PeriodicSlots {
    fn current_or_next(&self, now: Instant) -> Window {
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

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Listen {
    Until(Instant),
    SleepUntil(Instant),
}

pub(super) struct Schedule {
    slots: PeriodicSlots,
    sync_search: PeriodicSlots,
    last_beacon: Option<(u32, Instant)>,
    shutdown: Option<Window>,
    slot_until: Instant,
    hold_until: Instant,
}

impl Schedule {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            slots: PeriodicSlots {
                first: now,
                period: SLOT_PERIOD,
                length: SLOT_LENGTH,
            },
            sync_search: PeriodicSlots {
                first: now,
                period: SYNC_SEARCH_INTERVAL.max(SLOT_PERIOD * 3u32 + SYNC_GUARD),
                length: SLOT_PERIOD * 2u32 + SYNC_GUARD,
            },
            last_beacon: None,
            shutdown: None,
            slot_until: now,
            hold_until: now,
        }
    }

    /// Apply the advertised phase. A repeater can deliver the same slot twice.
    pub(super) fn synchronize(&mut self, now: Instant, payload: &[u8]) -> Option<u32> {
        let beacon = SyncBeacon::decode(payload)?;
        if let Some((previous, received_at)) = self.last_beacon
            && previous == beacon.slot
            && now - received_at < SYNC_GUARD
        {
            return None;
        }

        let period = Duration::from_millis(beacon.period_ms.into());
        let length = Duration::from_millis(beacon.length_ms.into());
        let until_next =
            Duration::from_millis(beacon.until_next_slot_ms.unwrap_or(beacon.period_ms).into());
        let next_start = now.saturating_add(until_next);
        let remaining = (until_next + length)
            .checked_sub(period)
            .unwrap_or_default();
        self.slot_until = now.saturating_add(remaining);
        self.last_beacon = Some((beacon.slot, now));
        self.slots = PeriodicSlots {
            first: next_start.saturating_sub(SYNC_GUARD),
            period,
            length: (length + SYNC_GUARD).min(period),
        };
        // Each beacon postpones the search until the end of the next slot.
        // If that beacon is missed, stay in RX for two full periods immediately.
        self.sync_search = PeriodicSlots {
            first: next_start.saturating_add(length),
            period: SYNC_SEARCH_INTERVAL.max(period * 3u32 + SYNC_GUARD),
            length: period * 2u32 + SYNC_GUARD,
        };
        Some(beacon.slot)
    }

    pub(super) fn sync_ack_sent(&mut self, now: Instant, pending: bool) {
        self.slot_until = now;
        if pending {
            self.modem_sent(now);
        }
    }

    pub(super) fn synchronized_slot_bounds(&self) -> (Instant, Instant) {
        let next_guard = self.slots.first;
        (next_guard.saturating_sub(self.slots.period), next_guard)
    }

    pub(super) fn next_probe(&self, now: Instant, scheduled_probe: Instant) -> Instant {
        let search = self.sync_search.current_or_next(now);
        if now < search.start {
            search.start
        } else {
            scheduled_probe.min(search.end)
        }
    }

    pub(super) fn search_window(&self, now: Instant) -> (Instant, Instant, Option<u32>) {
        let search = self.sync_search.current_or_next(now);
        let missed_slot = if search.start == self.sync_search.first {
            self.last_beacon.map(|(slot, _)| slot.wrapping_add(1))
        } else {
            None
        };
        (search.start, search.end, missed_slot)
    }

    pub(super) fn shutdown_announced(&mut self, received_at: Instant, sleep: Duration) {
        let wake = received_at.saturating_add(sleep);
        self.shutdown = Some(Window {
            start: received_at.max(wake.saturating_sub(SHUTDOWN_LEAD)),
            end: wake.saturating_add(MESSAGE_IDLE),
        });
    }

    pub(super) fn dashboard_traffic(&mut self, now: Instant) {
        self.hold_until = self.hold_until.max(now.saturating_add(MESSAGE_IDLE));
    }

    pub(super) fn modem_sent(&mut self, now: Instant) {
        self.hold_until = self.hold_until.max(now.saturating_add(TRAFFIC_LISTEN));
    }

    pub(super) fn listen(&self, now: Instant) -> Listen {
        let mut listen_until = self.hold_until.max(self.slot_until);
        let mut next_start = Instant::MAX;
        let windows = [
            Some(self.slots.current_or_next(now)),
            Some(self.sync_search.current_or_next(now)),
            self.shutdown,
        ];
        for window in windows.into_iter().flatten() {
            if window.start <= now {
                listen_until = listen_until.max(window.end);
            } else {
                next_start = next_start.min(window.start);
            }
        }
        if now < listen_until {
            Listen::Until(listen_until)
        } else {
            Listen::SleepUntil(next_start)
        }
    }
}
