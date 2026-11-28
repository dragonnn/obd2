//! nRF52840 (U2) connections on the LUCKFOX-LYRA-ZEROW PCB.
//!
//! SWDCLK/SWDIO remain dedicated to debugging. Unconnected GPIOs are omitted.

mod can;
pub mod eink;

pub use can::Can;
use defmt::{error, info, warn};
pub use eink::Eink;
use embassy_nrf::{
    Peri, bind_interrupts,
    buffered_uarte::{self, BufferedUarte},
    gpio::{Input, Level, Output, OutputDrive, Pull},
    peripherals,
    spim::{self, Spim},
    uarte::{self, Uarte},
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex};
use embassy_time::Timer;
use embedded_alloc::LlffHeap as Heap;
use static_cell::{ConstStaticCell, StaticCell};

pub type SpiBus = Mutex<CriticalSectionRawMutex, Spim<'static>>;
pub type SpiDevice<CS = Output<'static>> = embassy_embedded_hal::shared_bus::asynch::spi::SpiDevice<
    'static,
    CriticalSectionRawMutex,
    Spim<'static>,
    CS,
>;

static SPI_BUS: StaticCell<SpiBus> = StaticCell::new();
static LYRA_UART_RX: ConstStaticCell<[u8; 1024]> = ConstStaticCell::new([0; 1024]);
static LYRA_UART_TX: ConstStaticCell<[u8; 256]> = ConstStaticCell::new([0; 256]);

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
    // Buffered RX uses TIMER0, PPI_CH0/PPI_CH1 and PPI_GROUP0.
    pub lyra_uart: BufferedUarte<'static>, // UARTE0, TX P0.22 / RX P1.00, Lyra via U9
    pub ext_uart: Uarte<'static>,          // UARTE1, TX P0.04 / RX P0.05, J4.2 / J4.3
    pub radio: Peri<'static, peripherals::RADIO>,
    pub wdt: Peri<'static, peripherals::WDT>,
}

/// Keep these pins alive: dropping a GPIO driver resets its configuration.
/// I2C and ADC pins retain their types for use with peripheral drivers.
#[allow(dead_code)]
pub struct Pins {
    pub can_obd2_int: Input<'static>, // P1.10, NRF_CAN1_INT, U16 MCP2518FD
    pub can_listen_int: Input<'static>, // P1.13, NRF_CAN2_INT, U15 MCP2518FD
    pub cs3_eink: Output<'static>,    // P1.11, NRF_CS3_EINK
    pub rst: Output<'static>,         // P0.29, NRF_RST

    pub scl: Peri<'static, peripherals::P0_12>, // NRF_SCL, J2.2
    pub sda: Peri<'static, peripherals::P1_09>, // NRF_SDA, J2.3
    pub i2c_irq: Input<'static>,                // P0.30, NRF_I2C_IRQ, J2.1

    pub ext_uart_irq: Input<'static>, // P1.03, NRF_UART2_IRQ, J4.1

    pub ignition: Input<'static>, // NRF_ING12V+, R13/R14 divider
    pub lyra_power: LyraPower,
}

/// Lyra regulator enable latched by U11 (SN74LVC1G74) on CLK's rising edge.
pub struct LyraPower {
    pwr_clk: Output<'static>,   // P1.02, NRF_PWR_CLK, U11 CLK
    pwr_state: Output<'static>, // P1.01, NRF_PWR_STATE, U11 D
}

impl LyraPower {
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
pub async fn setup() -> Board {
    let mut config = embassy_nrf::config::Config::default();
    config.hfclk_source = embassy_nrf::config::HfclkSource::ExternalXtal;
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
    spi_config.frequency = spim::Frequency::M1;
    spi_config.mode = spim::MODE_0;
    spi_config.bit_order = spim::BitOrder::MsbFirst;
    spi_config.sck_drive = OutputDrive::HighDrive;
    spi_config.mosi_drive = OutputDrive::HighDrive;

    let pins = Pins {
        can_obd2_int: Input::new(p.P1_10, Pull::Up),
        can_listen_int: Input::new(p.P1_13, Pull::Up),
        cs3_eink: Output::new(p.P1_11, Level::High, OutputDrive::HighDrive),
        rst: Output::new(p.P0_29, Level::High, OutputDrive::Standard),
        scl: p.P0_12,
        sda: p.P1_09,
        i2c_irq: Input::new(p.P0_30, Pull::Up),
        ext_uart_irq: Input::new(p.P1_03, Pull::Up),
        ignition: Input::new(p.P0_03, Pull::None),
        lyra_power: LyraPower { pwr_clk, pwr_state },
    };
    let can_obd2_cs = Output::new(p.P0_07, Level::High, OutputDrive::HighDrive);
    let can_listen_cs = Output::new(p.P0_18, Level::High, OutputDrive::HighDrive);
    let spi = Spim::new(p.SPI3, SpiIrqs, p.P0_19, p.P0_23, p.P0_21, spi_config);
    use embassy_nrf::pac::{self};

    let spi = SPI_BUS.init(Mutex::new(spi));
    let mut board = Board {
        pins,
        spi,
        can_listen: Can::new(SpiDevice::new(spi, can_listen_cs), can_listen_shdn),
        can_obd2: Can::new(SpiDevice::new(spi, can_obd2_cs), can_obd2_shdn),
        // J6.3 NRF_SPI_CS, J6.2 NRF_SPI_IRQ, J6.1 NRF_SPI_RST.
        eink: Eink::new(spi, p.P0_31, p.P1_04, p.P1_06),
        lyra_uart: BufferedUarte::new(
            p.UARTE0,
            p.TIMER0,
            p.PPI_CH0,
            p.PPI_CH1,
            p.PPI_GROUP0,
            p.P1_00,
            p.P0_22,
            UartIrqs,
            uart_config.clone(),
            LYRA_UART_RX.take(),
            LYRA_UART_TX.take(),
        ),
        ext_uart: Uarte::new(p.UARTE1, p.P0_05, p.P0_04, UartIrqs, uart_config),
        radio: p.RADIO,
        wdt: p.WDT,
    };

    // U13 holds the Lyra power latch in reset for up to 350 ms after power-on.
    // Establish every GPIO and UART before waiting or initializing CAN.
    Timer::after_millis(400).await;
    info!("can init start");
    for i in 0..5000 {
        let name = "can_listen";
        let controller = &mut board.can_listen;
        match controller.init().await {
            Ok(variant) => {
                info!(
                    "{} async driver initialized: {:?}, 40 MHz, 500 kbit/s classic CAN",
                    name, variant
                );
                match controller.sleep().await {
                    Ok(()) => {
                        info!("{} sleep requested", name);
                        break;
                    }
                    Err(error) => warn!("{} sleep failed: {:?}", name, error),
                }
                error!("wtf break");
                break;
            }
            Err(error) => warn!("{} async driver initialization failed: {:?}", name, error),
        }
        Timer::after_millis(10).await;
    }

    for i in 0..5000 {
        let name = "can_obd2";
        let controller = &mut board.can_obd2;
        match controller.init().await {
            Ok(variant) => {
                info!(
                    "{} async driver initialized: {:?}, 40 MHz, 500 kbit/s classic CAN",
                    name, variant
                );
                match controller.sleep().await {
                    Ok(()) => {
                        info!("{} sleep requested", name);
                        break;
                    }
                    Err(error) => warn!("{} sleep failed: {:?}", name, error),
                }
                error!("wtf break");
                break;
            }
            Err(error) => warn!("{} async driver initialization failed: {:?}", name, error),
        }
    }
    Timer::after_millis(2000).await;

    board
}
