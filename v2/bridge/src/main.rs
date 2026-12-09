#![no_std]
#![no_main]
#![feature(impl_trait_in_assoc_type)]

extern crate alloc;

mod hfxo;
mod modem_uart;
mod radio;

use defmt::*;
use embassy_executor::Spawner;
use embassy_nrf::{
    Peri,
    gpio::{Input, Level, Output, OutputDrive, Pull},
    peripherals,
    wdt::{Config, Watchdog, WatchdogHandle},
};
use embassy_time::Duration;
use embassy_time::Timer;
use embedded_alloc::LlffHeap as Heap;
use modem_uart::ModemUart;
use static_cell::ConstStaticCell;
use {defmt_rtt as _, panic_probe as _};

#[global_allocator]
static HEAP: Heap = Heap::empty();

static HEAP_MEMORY: ConstStaticCell<[u8; 4096]> = ConstStaticCell::new([0; 4096]);

pub struct Wdg(WatchdogHandle);

impl Wdg {
    pub async fn new(wdt: Peri<'static, peripherals::WDT>) -> (Self, Self) {
        let mut config = Config::default();
        config.timeout_ticks = 32768 * 120;

        #[cfg(not(debug_assertions))]
        {
            config.action_during_debug_halt = embassy_nrf::wdt::HaltConfig::Pause;
        }

        let (_wdt, [handle, handle2]) = match Watchdog::try_new(wdt, config) {
            Ok(x) => x,
            Err(_) => {
                defmt::error!(
                    "watchdog already active with wrong config, waiting for it to timeout..."
                );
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
    let mut config = embassy_nrf::config::Config::default();
    config.hfclk_source = embassy_nrf::config::HfclkSource::Internal;
    config.lfclk_source = embassy_nrf::config::LfclkSource::ExternalXtal;
    // Thingy:91 ties VDD and VDDH to 1.8 V, so it uses REG1 in Normal Voltage mode.
    config.dcdc.reg1 = true;

    let p = embassy_nrf::init(config);
    let heap = HEAP_MEMORY.take();
    // SAFETY: The static cell gives the allocator exclusive storage for its lifetime.
    unsafe { HEAP.init(heap.as_mut_ptr() as usize, heap.len()) };
    let (mut wdg0, mut wdg1) = Wdg::new(p.WDT).await;

    let modem_uart = ModemUart {
        uarte: p.UARTE0,
        rxd: p.P0_22, // MCU_IF6
        txd: p.P0_19, // MCU_IF7
        timer: p.TIMER0,
        ppi_rx_idle: p.PPI_CH0,
        ppi_stop_rx: p.PPI_CH1,
        rx_wake: Input::new(p.P0_25, Pull::Down), // MCU_IF5
        tx_wake: Output::new(p.P1_00, Level::Low, OutputDrive::Standard), // MCU_IF4
    };

    spawner.spawn(unwrap!(modem_uart::run(modem_uart)));
    spawner.spawn(unwrap!(radio::run(p.RADIO)));

    loop {
        wdg0.pet().await;
        wdg1.pet().await;
        Timer::after_secs(10).await;
    }
}
