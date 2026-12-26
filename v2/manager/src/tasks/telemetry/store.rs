use embassy_sync::channel::DynamicSender;
use embassy_time::Instant;
use heapless::{Vec, index_map::FnvIndexMap, index_set::FnvIndexSet};
use strum::EnumCount;
use types::{Pid, PidError, PidKind, TxFrame};

// The heapless map and set require a power-of-two capacity.
const PID_CAPACITY: usize = Pid::COUNT.next_power_of_two();
const ERROR_CAPACITY: usize = PidError::COUNT.next_power_of_two();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Dashboard,
    LocalCan,
}

pub struct PidReading {
    pub pid: Pid,
    #[allow(dead_code, reason = "Retained for source tracking across Dashboard and local CAN updates")]
    pub source: Source,
    pub observed_at: Instant,
    // A sample stays new until it is successfully queued for transmission.
    new: bool,
}

pub(super) struct PendingPidReports {
    kinds: Vec<PidKind, { Pid::COUNT }>,
    errors_left: usize,
}

impl PendingPidReports {
    pub(super) fn is_empty(&self) -> bool {
        self.kinds.is_empty() && self.errors_left == 0
    }
}

pub(super) struct PidReports {
    readings: FnvIndexMap<PidKind, PidReading, PID_CAPACITY>,
    errors: FnvIndexSet<PidError, ERROR_CAPACITY>,
}

impl PidReports {
    pub const fn new() -> Self {
        Self { readings: FnvIndexMap::new(), errors: FnvIndexSet::new() }
    }

    pub fn update(&mut self, source: Source, pid: Pid) {
        let kind = PidKind::from(&pid);
        let reading = PidReading { pid, source, observed_at: Instant::now(), new: true };
        assert!(self.readings.insert(kind, reading).is_ok());
    }

    pub fn record_error(&mut self, error: PidError) {
        if let Some(kind) = error.kind() {
            self.readings.swap_remove(&kind);
        }
        self.errors.insert(error).unwrap();
    }

    pub(super) fn get(&self, kind: PidKind) -> Option<&PidReading> {
        self.readings.get(&kind)
    }

    // Resolve each kind when space opens in the radio queue.
    pub(super) fn pending_reports(&self) -> PendingPidReports {
        let mut kinds: Vec<_, { Pid::COUNT }> =
            self.readings.iter().filter(|(_, r)| r.new).map(|(&kind, _)| kind).collect();
        kinds.reverse();
        PendingPidReports { kinds, errors_left: self.errors.len() }
    }

    pub(super) fn queue_next_frame(&mut self, pending: &mut PendingPidReports, output: DynamicSender<'_, TxFrame>) {
        while let Some(&kind) = pending.kinds.last() {
            let Some(reading) = self.readings.get_mut(&kind) else {
                // A failed request removed this reading during the flush.
                pending.kinds.pop();
                continue;
            };
            if output.try_send(TxFrame::Obd2Pid(reading.pid.clone())).is_ok() {
                reading.new = false;
                pending.kinds.pop();
            }
            return;
        }
        if pending.errors_left > 0 {
            let error = self.errors.first().unwrap().clone();
            if output.try_send(TxFrame::Obd2PidError(error.clone())).is_ok() {
                self.errors.shift_remove(&error);
                pending.errors_left -= 1;
            }
        }
    }
}
