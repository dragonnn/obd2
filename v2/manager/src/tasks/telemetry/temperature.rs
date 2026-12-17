use core::cell::Cell;

use embassy_futures::select::{Either, select};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use embassy_time::{Duration, Timer, with_timeout};
use heapless::HistoryBuf;

use crate::board::Temperature;

const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const READ_TIMEOUT: Duration = Duration::from_millis(10);
const WINDOW: usize = 8;

static ENABLED: Signal<CriticalSectionRawMutex, bool> = Signal::new();
static AVERAGE: Mutex<CriticalSectionRawMutex, Cell<Option<f32>>> = Mutex::new(Cell::new(None));

/// Zero-sized handle to the shared die temperature sampler.
pub struct TemperatureControl;

impl TemperatureControl {
    pub const fn new() -> Self {
        Self
    }

    pub fn start(&self) {
        AVERAGE.lock(|value| value.set(None));
        ENABLED.signal(true);
    }

    pub fn stop(&self) {
        ENABLED.signal(false);
    }

    /// Rolling mean in Celsius, retained while stopped for the e-ink clock.
    pub fn get(&self) -> Option<f32> {
        AVERAGE.lock(Cell::get)
    }
}

pub(super) async fn sample(sensor: &mut Temperature) {
    let mut enabled = false;
    loop {
        if !enabled {
            enabled = ENABLED.wait().await;
            continue;
        }
        // A stop cancels even an in-flight conversion and releases the crystal.
        let Either::First(next) = select(ENABLED.wait(), measure(sensor)).await;
        enabled = next;
    }
}

async fn measure(sensor: &mut Temperature) -> ! {
    let mut samples = HistoryBuf::<f32, WINDOW>::new();
    loop {
        match with_timeout(READ_TIMEOUT, sensor.read_celsius()).await {
            Ok(celsius) => {
                samples.write(celsius);
                let mean = samples.as_slice().iter().sum::<f32>() / samples.len() as f32;
                AVERAGE.lock(|value| value.set(Some(mean)));
                if samples.len() == 1 {
                    info!("nRF52840 die temperature {} C", celsius);
                }
                debug!("die temperature {} C, {}-sample average {} C", celsius, samples.len(), mean);
            }
            Err(_) => {
                warn!("nRF52840 temperature read timed out");
                samples.clear();
                AVERAGE.lock(|value| value.set(None));
            }
        }
        Timer::after(SAMPLE_INTERVAL).await;
    }
}

#[embassy_executor::task]
pub async fn run(mut sensor: Temperature) {
    sample(&mut sensor).await;
}
