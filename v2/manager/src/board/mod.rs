//! nRF52840 (U2) connections on the dashboard carrier PCB.
//!
//! SWDCLK/SWDIO remain dedicated to debugging. Unconnected GPIOs are omitted.

mod can;
mod dashboard_uart;
pub mod eink;
mod hfxo;
pub mod ieee802154;

pub use can::{Can, Error as CanError};
pub use dashboard_uart::{DashboardUart, DashboardUartRx, DashboardUartTx};
use defmt::{error, info, warn};
pub use eink::Eink;
use embassy_nrf::{
    Peri, bind_interrupts, buffered_uarte,
    gpio::{Input, Level, Output, OutputDrive, Pin, Pull},
    pac, peripherals,
    radio::ieee802154::Radio,
    spim::{self, Spim},
    uarte::{self, Uarte},
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex};
use embassy_time::Timer;
use embedded_alloc::LlffHeap as Heap;
pub use hfxo::Hfxo;
use static_cell::{ConstStaticCell, StaticCell};

pub type SpiBus = Mutex<CriticalSectionRawMutex, Spim<'static>>;
pub type SpiDevice<CS = Output<'static>> =
    embassy_embedded_hal::shared_bus::asynch::spi::SpiDevice<'static, CriticalSectionRawMutex, Spim<'static>, CS>;

static SPI_BUS: StaticCell<SpiBus> = StaticCell::new();
static DASHBOARD_UART_RX: ConstStaticCell<[u8; 1024]> = ConstStaticCell::new([0; 1024]);
static DASHBOARD_UART_TX: ConstStaticCell<[u8; 256]> = ConstStaticCell::new([0; 256]);

// One byte-aligned update can use up to FRAME_BYTES, plus allocator bookkeeping.
const HEAP_BYTES: usize = 4 * 1024;
#[global_allocator]
static HEAP: Heap = Heap::empty();
static HEAP_MEMORY: ConstStaticCell<[u8; HEAP_BYTES]> = ConstStaticCell::new([0; HEAP_BYTES]);

bind_interrupts!(struct UartIrqs {
    UARTE0 => buffered_uarte::InterruptHandler<peripherals::UARTE0>;
    UARTE1 => uarte::InterruptHandler<peripherals::UARTE1>;
});

bind_interrupts!(struct SpiIrqs {
    SPIM3 => spim::InterruptHandler<peripherals::SPI3>;
});

pub struct Board {
    pub pins: Pins,
    /// Shared SPIM3 bus. Other peripherals can use `SpiDevice::new(spi, cs)`.
    pub spi: &'static SpiBus, // SCK P0.19 / MISO P0.23 / MOSI P0.21
    pub can_listen: Can, // CAN2/U15, CAN LISTEN
    pub can_obd2: Can,   // CAN1/U16, OBD2 CAN
    pub eink: Eink,      // Waveshare HAT on J6 and the shared SPI bus
    pub dashboard_uart: DashboardUart,
    pub ext_uart: Uarte<'static>, // UARTE1, TX P0.04 / RX P0.05, J4.2 / J4.3
    pub radio: Radio<'static>,
    pub wdt: Peri<'static, peripherals::WDT>,
}

/// Keep these pins alive: dropping a GPIO driver resets its configuration.
/// I2C and ADC pins retain their types for use with peripheral drivers.
#[allow(dead_code)]
pub struct Pins {
    pub cs3_eink: Output<'static>, // P1.11, NRF_CS3_EINK
    pub rst: Output<'static>,      // P0.29, NRF_RST

    pub scl: Peri<'static, peripherals::P0_12>, // NRF_SCL, J2.2
    pub sda: Peri<'static, peripherals::P1_09>, // NRF_SDA, J2.3
    pub i2c_irq: Input<'static>,                // P0.30, NRF_I2C_IRQ, J2.1

    pub ext_uart_irq: Input<'static>, // P1.03, NRF_UART2_IRQ, J4.1

    pub ignition: Input<'static>, // NRF_ING12V+, R13/R14 divider
    pub dashboard_power: DashboardPower,
}

/// Dashboard regulator enable latched by U11 (SN74LVC1G74) on CLK's rising edge.
pub struct DashboardPower {
    pwr_clk: Output<'static>,   // P1.02, NRF_PWR_CLK, U11 CLK
    pwr_state: Output<'static>, // P1.01, NRF_PWR_STATE, U11 D
}

impl DashboardPower {
    pub async fn power_on(&mut self) {
        self.set_power(Level::High).await;
    }

    pub async fn power_off(&mut self) {
        self.set_power(Level::Low).await;
    }

    async fn set_power(&mut self, state: Level) {
        self.pwr_state.set_level(state);
        Timer::after_millis(5).await;
        self.pwr_clk.set_low();
        // Allow data setup time before the rising edge, then hold it through
        // the clock pulse. Both pins remain driven after the latch updates.
        Timer::after_millis(5).await;
        self.pwr_clk.set_high();
        Timer::after_millis(5).await;
        self.pwr_clk.set_low();
    }
}

/// Establish idle GPIO levels before initializing the CAN controllers.
pub fn setup() -> Board {
    let mut config = embassy_nrf::config::Config::default();
    // The radio and dashboard UART request the high-frequency crystal as needed.
    config.hfclk_source = embassy_nrf::config::HfclkSource::Internal;
    config.lfclk_source = embassy_nrf::config::LfclkSource::ExternalXtal;
    config.dcdc.reg0 = false;
    config.dcdc.reg0_voltage = None;
    config.dcdc.reg1 = true;

    let p = embassy_nrf::init(config);
    let heap = HEAP_MEMORY.take();
    // SAFETY: The static cell hands out its storage once for the lifetime of the allocator.
    unsafe { HEAP.init(heap.as_mut_ptr() as usize, heap.len()) };
    info!("start board setup");

    // MAX3051 shutdown is active high. Set these first and retain both drivers.
    // U3/U5 SHDN are grounded; they shut down with the switched regulator rail.
    let can_obd2_shdn = Output::new(p.P1_15, Level::Low, OutputDrive::Standard);
    let can_listen_shdn = Output::new(p.P0_28, Level::Low, OutputDrive::Standard);

    // U11 latches D on CLK's rising edge. Start CLK low without clocking it.
    let pwr_clk = Output::new(p.P1_02, Level::Low, OutputDrive::Standard);
    let pwr_state = Output::new(p.P1_01, Level::Low, OutputDrive::Standard);

    let mut uart_config = uarte::Config::default();
    uart_config.baudrate = uarte::Baudrate::Baud115200;
    uart_config.parity = uarte::Parity::Excluded;

    let mut spi_config = spim::Config::default();
    spi_config.frequency = spim::Frequency::M4;
    spi_config.mode = spim::MODE_0;
    spi_config.bit_order = spim::BitOrder::MsbFirst;
    spi_config.sck_drive = OutputDrive::HighDrive;
    spi_config.mosi_drive = OutputDrive::HighDrive;

    let pins = Pins {
        cs3_eink: Output::new(p.P1_11, Level::High, OutputDrive::HighDrive),
        rst: Output::new(p.P0_29, Level::High, OutputDrive::Standard),
        scl: p.P0_12,
        sda: p.P1_09,
        i2c_irq: Input::new(p.P0_30, Pull::Up),
        ext_uart_irq: Input::new(p.P1_03, Pull::Up),
        ignition: Input::new(p.P0_03, Pull::None),
        dashboard_power: DashboardPower { pwr_clk, pwr_state },
    };
    let can_obd2_cs = Output::new(p.P0_07, Level::High, OutputDrive::HighDrive);
    let can_listen_cs = Output::new(p.P0_18, Level::High, OutputDrive::HighDrive);
    let miso_pin = usize::from(p.P0_23.pin());
    let spi = Spim::new(p.SPI3, SpiIrqs, p.P0_19, p.P0_23, p.P0_21, spi_config);
    // Bias the MCP2518FD SDO lines when idle. Eink saves this pin configuration
    // and restores it after temporarily driving the pin as its D/C output.
    pac::P0.pin_cnf(miso_pin).modify(|config| config.set_pull(pac::gpio::vals::Pull::Pulldown));

    let spi = SPI_BUS.init(Mutex::new(spi));
    let mut radio = Radio::new(p.RADIO, ieee802154::Ieee802154Irqs);
    radio.set_channel(15);

    let mut board = Board {
        pins,
        spi,
        can_listen: Can::new(
            SpiDevice::new(spi, can_listen_cs),
            can_listen_shdn,
            Input::new(p.P1_13, Pull::Up), // NRF_CAN2_INT, U15
        ),
        can_obd2: Can::new(
            SpiDevice::new(spi, can_obd2_cs),
            can_obd2_shdn,
            Input::new(p.P1_10, Pull::Up), // NRF_CAN1_INT, U16
        ),
        // J6.3 NRF_SPI_CS, J6.2 NRF_SPI_IRQ, J6.1 NRF_SPI_RST.
        eink: Eink::new(spi, p.P0_31, p.P1_04, p.P1_06),
        dashboard_uart: DashboardUart {
            uarte: p.UARTE0,
            timer: p.TIMER0,
            ppi_count: p.PPI_CH0,
            ppi_restart: p.PPI_CH1,
            ppi_group: p.PPI_GROUP0,
            rxd: p.P1_00,
            txd: p.P0_22,
            config: uart_config.clone(),
            rx_buffer: DASHBOARD_UART_RX.take(),
            tx_buffer: DASHBOARD_UART_TX.take(),
        },
        ext_uart: Uarte::new(p.UARTE1, p.P0_05, p.P0_04, UartIrqs, uart_config),
        radio,
        wdt: p.WDT,
    };

    board
}
