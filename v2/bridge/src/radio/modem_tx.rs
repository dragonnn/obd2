use embassy_time::{Duration, Instant};

// The radio driver already retries busy fragments with random backoff.
// Return to RX between whole-message attempts and bound head-of-line blocking.
const RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(5), Duration::from_millis(10)];

pub(super) struct ModemTx<const N: usize> {
    pub(super) bytes: heapless::Vec<u8, N>,
    pub(super) retry_at: Instant,
    retries: usize,
}

impl<const N: usize> ModemTx<N> {
    pub(super) fn new(bytes: heapless::Vec<u8, N>) -> Self {
        Self {
            bytes,
            retry_at: Instant::MIN,
            retries: 0,
        }
    }

    pub(super) fn attempt(&self) -> usize {
        self.retries + 1
    }

    pub(super) fn schedule_retry(&mut self, now: Instant) -> bool {
        let Some(delay) = RETRY_DELAYS.get(self.retries) else {
            return false;
        };
        self.retry_at = now + *delay;
        self.retries += 1;
        true
    }
}
