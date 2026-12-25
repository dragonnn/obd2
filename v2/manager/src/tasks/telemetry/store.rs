use core::{
    cell::Cell,
    hash::{Hash, Hasher},
};

use embassy_sync::channel::DynamicSender;
use embassy_time::Instant;
use heapless::{Vec, index_set::FnvIndexSet};
use strum::EnumCount;
use types::{Pid, PidError, PidKind, TxFrame};

// FnvIndexSet requires a power-of-two capacity.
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
    new: Cell<bool>,
}

impl Hash for PidReading {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.pid.hash(state);
    }
}

impl PartialEq for PidReading {
    fn eq(&self, other: &Self) -> bool {
        self.pid == other.pid
    }
}

impl Eq for PidReading {}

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
    readings: FnvIndexSet<PidReading, PID_CAPACITY>,
    errors: FnvIndexSet<PidError, ERROR_CAPACITY>,
}

impl PidReports {
    pub const fn new() -> Self {
        Self { readings: FnvIndexSet::new(), errors: FnvIndexSet::new() }
    }

    pub fn update(&mut self, source: Source, pid: Pid) {
        let reading = PidReading { pid, source, observed_at: Instant::now(), new: Cell::new(true) };
        // Inserting an equal key alone would keep the previous sample.
        self.readings.swap_remove(&reading);
        assert!(self.readings.insert(reading).is_ok());
    }

    pub fn record_error(&mut self, error: PidError) {
        self.errors.insert(error).unwrap();
    }

    pub(super) fn get(&self, kind: PidKind) -> Option<&PidReading> {
        self.readings.iter().find(|r| PidKind::from(&r.pid) == kind)
    }

    // Replacing a reading can move other entries. Freeze the kinds for this
    // interval and resolve each to its latest sample when space opens.
    pub(super) fn pending_reports(&self) -> PendingPidReports {
        let mut kinds: Vec<_, { Pid::COUNT }> =
            self.readings.iter().filter(|r| r.new.get()).map(|r| PidKind::from(&r.pid)).collect();
        kinds.reverse();
        PendingPidReports { kinds, errors_left: self.errors.len() }
    }

    pub(super) fn queue_next_frame(&mut self, pending: &mut PendingPidReports, output: DynamicSender<'_, TxFrame>) {
        if let Some(&kind) = pending.kinds.last() {
            let reading = self.get(kind).unwrap();
            if output.try_send(TxFrame::Obd2Pid(reading.pid.clone())).is_ok() {
                reading.new.set(false);
                pending.kinds.pop();
            }
        } else if pending.errors_left > 0 {
            let error = self.errors.first().unwrap().clone();
            if output.try_send(TxFrame::Obd2PidError(error.clone())).is_ok() {
                self.errors.shift_remove(&error);
                pending.errors_left -= 1;
            }
        }
    }
}
