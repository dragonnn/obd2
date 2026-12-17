#![no_std]
#![no_main]
#![feature(impl_trait_in_assoc_type)]
#[macro_use]
extern crate defmt;

use defmt::*;
use defmt_rtt as _;
use embassy_executor::Spawner;
use embassy_nrf::{
    Peri, peripherals,
    wdt::{Config, Watchdog, WatchdogHandle},
};
use embassy_time::{Duration, Timer};
use manager::board;
use panic_probe as _;

mod persist;
mod prelude;
mod rtc;
mod tasks;

pub struct Wdg(WatchdogHandle);

impl Wdg {
    pub async fn new(wdt: Peri<'static, peripherals::WDT>) -> (Self, Self) {
        let mut config = Config::default();

        #[cfg(not(debug_assertions))]
        {
            config.timeout_ticks = 32768 * 120;
            config.action_during_debug_halt = embassy_nrf::wdt::HaltConfig::Pause;
        }

        #[cfg(debug_assertions)]
        {
            config.timeout_ticks = 32768 * 120;
        }

        let (_wdt, [handle, handle2]) = match Watchdog::try_new(wdt, config) {
            Ok(x) => x,
            Err(_) => {
                defmt::error!("watchdog already active with wrong config, waiting for it to timeout...");
                loop {
                    Timer::after(Duration::from_millis(100)).await;
                }
            }
        };

        (Self(handle), Self(handle2))
    }

    pub async fn pet(&mut self) {
        self.0.pet();
    }
}

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let board::Board {
        pins,
        spi,
        can_listen,
        can_obd2,
        eink,
        dashboard_uart,
        ext_uart: _ext_uart,
        radio,
        temperature,
        rtc,
        wdt,
    } = board::setup();
    rtc::init(rtc, persist::init());
    let (mut wdg0, mut wdg1) = Wdg::new(wdt).await;

    info!("Main loop");
    spawner.spawn(spi_idle(spi).unwrap());
    let (rpc_server, rpc_sender) = tasks::dashboard::rpc::init(&dashboard_uart, spawner);
    spawner.spawn(tasks::dashboard::rpc::run(dashboard_uart, rpc_server).unwrap());
    spawner.spawn(tasks::car::ignition::run(pins.ignition).unwrap());
    spawner.spawn(tasks::car::state::run().unwrap());
    spawner.spawn(tasks::eink::state::run(eink).unwrap());
    spawner.spawn(tasks::dashboard::state::run(pins.dashboard_power, rpc_sender).unwrap());
    spawner.spawn(tasks::can::obd2::run(can_obd2).unwrap());
    spawner.spawn(tasks::can::listen::run(can_listen).unwrap());
    spawner.spawn(tasks::telemetry::temperature::run(temperature).unwrap());
    spawner.spawn(tasks::telemetry::run().unwrap());
    spawner.spawn(tasks::radio::run_delivery().unwrap());
    spawner.spawn(tasks::radio::run(radio).unwrap());

    loop {
        wdg0.pet().await;
        wdg1.pet().await;
        embassy_time::Timer::after_secs(10).await;
    }
}

#[embassy_executor::task]
async fn spi_idle(spi: &'static board::SpiBus) {
    spi.run_idle().await;
}
