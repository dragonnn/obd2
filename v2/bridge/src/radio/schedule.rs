use ::radio::{
    PeriodicSlots, SLOT_LENGTH, SLOT_PERIOD, SYNC_GUARD, SYNC_MISSED_SLOTS, SyncBeacon, SyncSearch,
    TRAFFIC_LISTEN, Window,
};
use embassy_time::{Duration, Instant};

const SHUTDOWN_LEAD: Duration = Duration::from_secs(30);
const MESSAGE_IDLE: Duration = Duration::from_secs(120);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Listen {
    Until(Instant),
    SleepUntil(Instant),
}

pub(super) struct Schedule {
    slots: PeriodicSlots,
    sync_search: SyncSearch,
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
            sync_search: SyncSearch::new(now, SLOT_PERIOD, SYNC_GUARD),
            last_beacon: None,
            shutdown: None,
            slot_until: now,
            hold_until: now,
        }
    }

    /// Apply the advertised phase. A repeater can deliver the same slot twice.
    pub(super) fn synchronize(&mut self, now: Instant, beacon: SyncBeacon) -> Option<u32> {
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
        // Keep listening in normal slots until the last tolerated window closes.
        let search_at = next_start
            .saturating_add(period * (SYNC_MISSED_SLOTS - 1))
            .saturating_add(length);
        self.sync_search = SyncSearch::new(search_at, period, SYNC_GUARD);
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
        let missed_slot = if search.start == self.sync_search.first() {
            self.last_beacon
                .map(|(slot, _)| slot.wrapping_add(SYNC_MISSED_SLOTS))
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
