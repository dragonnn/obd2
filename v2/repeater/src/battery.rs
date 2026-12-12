use embassy_nrf::{gpio::Output, saadc::Saadc};
use embassy_time::Timer;

const ADC_FULL_SCALE_MV: u32 = 1800; // 0.6 V internal reference with gain 1/3.
const ADC_COUNTS: u32 = 4096;
const BATTERY_DIVIDER: u32 = 3;

pub struct BatteryMonitor<'d> {
    adc: Saadc<'d, 1>,
    enable: Output<'d>,
}

impl<'d> BatteryMonitor<'d> {
    pub fn new(adc: Saadc<'d, 1>, enable: Output<'d>) -> Self {
        Self { adc, enable }
    }

    pub async fn read_mv(&mut self) -> u16 {
        self.enable.set_low();
        Timer::after_millis(30).await;
        let mut sample = [0];
        self.adc.sample(&mut sample).await;
        self.enable.set_high();

        let raw = sample[0].max(0) as u32;
        ((raw * ADC_FULL_SCALE_MV * BATTERY_DIVIDER + ADC_COUNTS / 2) / ADC_COUNTS) as u16
    }
}
