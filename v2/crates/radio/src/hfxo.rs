use core::cell::Cell;

use embassy_nrf::pac::CLOCK;
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_time::Timer;

static USERS: Mutex<CriticalSectionRawMutex, Cell<usize>> = Mutex::new(Cell::new(0));

/// Keeps the high-frequency crystal running for a peripheral that needs it.
#[must_use]
pub struct Hfxo(());

impl Hfxo {
    pub async fn start() -> Self {
        USERS.lock(|users| {
            let count = users.get();
            if count == 0 {
                CLOCK.events_hfclkstarted().write_value(0);
                CLOCK.tasks_hfclkstart().write_value(1);
            }
            users.set(count + 1);
        });
        // Hold the request while waiting so cancellation also releases it.
        let clock = Self(());
        while CLOCK.events_hfclkstarted().read() == 0 {
            Timer::after_micros(100).await;
        }
        clock
    }
}

impl Drop for Hfxo {
    fn drop(&mut self) {
        USERS.lock(|users| {
            let count = users.get() - 1;
            users.set(count);
            if count == 0 {
                CLOCK.tasks_hfclkstop().write_value(1);
            }
        });
    }
}
