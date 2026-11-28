//! Waveshare 2.13-inch monochrome HAT (FPC-A002, SSD1680).

use alloc::vec::Vec;
use core::convert::Infallible;

use defmt::{info, warn};
use embassy_nrf::{
    Peri,
    gpio::{Input, Level, Output, OutputDrive, Pull},
    pac::{self, gpio, shared, spim},
    peripherals::{P0_31, P1_04, P1_06},
};
use embassy_time::{Delay, Duration, Timer, block_for};
use embedded_graphics::{pixelcolor::BinaryColor, prelude::*};
use embedded_hal::digital::{ErrorType, InputPin, OutputPin};
use embedded_hal_async::digital::Wait;
use epdsi::{
    bus::EpdBusError, controllers::ssd168x::cmd, graphics::buffer::PageBuffer, prelude::*,
};
use static_cell::ConstStaticCell;

use super::{SpiBus, SpiDevice};

pub const WIDTH: u32 = 122;
pub const HEIGHT: u32 = 250;
const ROW_BYTES: usize = WIDTH.div_ceil(8) as usize;
pub const FRAME_BYTES: usize = ROW_BYTES * HEIGHT as usize;

// Zero-initialized so the framebuffer lives in RAM without a flash initializer.
static FRAMEBUFFER: ConstStaticCell<[u8; FRAME_BYTES]> = ConstStaticCell::new([0; FRAME_BYTES]);
static DISPLAYED_FRAME: ConstStaticCell<[u8; FRAME_BYTES]> = ConstStaticCell::new([0; FRAME_BYTES]);

struct Waveshare213;

impl EpdPanel for Waveshare213 {
    const WIDTH: u32 = WIDTH;
    const HEIGHT: u32 = HEIGHT;
}

const DC_PIN: usize = 23; // P0.23 / J6.4, shared with the CAN controllers' SDO.
// Two 1 MHz SPI clock periods on the 64 MHz nRF52840 core.
const CAN_SDO_RELEASE_CYCLES: u32 = 128;

type DisplaySpi = SpiDevice<ChipSelect>;
type DisplayBus = SpiBusWrapper<DisplaySpi, DataCommand, Reset, Busy>;
type PanelDriver = EpdDriver<DisplayBus, Ssd1680Controller, Waveshare213>;
pub type Error = EpdBusError<
    <SpiDevice as embedded_hal::spi::ErrorType>::Error,
    Infallible,
    Infallible,
    Infallible,
>;

/// Monochrome drawing target with native panel coordinates. `On` is black and `Off` is white.
/// Drawing updates the framebuffer. Call [`Self::flush`] to refresh the panel.
pub struct Eink {
    driver: PanelDriver,
    frame: PageBuffer<'static>,
    // Retain pixels already on the panel so byte-aligned writes preserve neighbors
    // even when the main framebuffer has pending changes outside the requested region.
    displayed: &'static mut [u8; FRAME_BYTES],
    has_base_frame: bool,
}

impl Eink {
    pub(super) fn new(
        spi: &'static SpiBus,
        cs: Peri<'static, P0_31>,
        irq: Peri<'static, P1_04>,
        rst: Peri<'static, P1_06>,
    ) -> Self {
        let busy = Busy(Input::new(irq, Pull::None));
        let cs = ChipSelect {
            pin: Output::new(cs, Level::High, OutputDrive::HighDrive),
            miso_psel: pac::SPIM3.psel().miso().read(),
            miso_config: pac::P0.pin_cnf(DC_PIN).read(),
        };
        let reset = Reset(Output::new(rst, Level::High, OutputDrive::Standard));
        let bus = SpiBusWrapper::new(SpiDevice::new(spi, cs), DataCommand, reset, busy);
        let controller = Ssd1680Controller::for_panel::<Waveshare213>();
        let mut frame = PageBuffer::new(FRAMEBUFFER.take(), WIDTH, HEIGHT, 0);
        frame.clear_byte(0xFF);
        Self {
            driver: EpdDriver::new(bus, controller),
            frame,
            displayed: DISPLAYED_FRAME.take(),
            has_base_frame: false,
        }
    }

    /// Reset and initialize the display. Call again after deep sleep.
    pub async fn init(&mut self) -> Result<(), Error> {
        self.has_base_frame = false;
        self.driver.init(&mut Delay).await
    }

    /// Reset and initialize the display. Call again after deep sleep.
    pub async fn wakeup(&mut self) -> Result<(), Error> {
        self.init().await
    }

    /// Send the framebuffer to the panel and wait for a full refresh.
    /// Initialize or wake the panel before calling this method.
    pub async fn flush(&mut self) -> Result<(), Error> {
        self.has_base_frame = false;
        let frame = self.frame.as_slice();
        let bus = self.driver.bus_mut();
        // An interrupted partial refresh can still be asserting BUSY.
        Timer::after_millis(1).await;
        bus.wait_busy(true).await?;
        configure_panel(bus, 0x05).await?;
        self.driver.set_window(0, 0, WIDTH - 1, HEIGHT - 1).await?;
        write_panel_planes(&mut self.driver, 0, 0, frame).await?;
        self.driver.refresh(&mut Delay).await?;
        self.displayed.copy_from_slice(frame);
        self.has_base_frame = true;
        Ok(())
    }

    /// Create a drawing target for an in-bounds, non-empty panel rectangle.
    /// The target starts with the current framebuffer contents and uses coordinates
    /// relative to `(x, y)`. Drawing immediately updates the main framebuffer.
    pub fn prepare_partial_update(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<PartialUpdate<'_>, PartialUpdateError> {
        if width == 0
            || height == 0
            || x.saturating_add(width) > WIDTH
            || y.saturating_add(height) > HEIGHT
        {
            return Err(PartialUpdateError::InvalidRegion);
        }

        let x_end = x + width - 1;
        let stride = (x_end / 8 - x / 8 + 1) as usize;
        let len = stride * height as usize;
        let mut frame = Vec::new();
        frame
            .try_reserve_exact(len)
            .map_err(|_| PartialUpdateError::OutOfMemory)?;
        for row in self
            .frame
            .as_slice()
            .chunks_exact(ROW_BYTES)
            .skip(y as usize)
            .take(height as usize)
        {
            let start = (x / 8) as usize;
            frame.extend_from_slice(&row[start..start + stride]);
        }

        Ok(PartialUpdate {
            eink: self,
            x,
            y,
            size: Size::new(width, height),
            stride,
            frame,
        })
    }

    pub async fn sleep(&mut self) -> Result<(), Error> {
        self.has_base_frame = false;
        self.driver.sleep(&mut Delay).await
    }
}

impl OriginDimensions for Eink {
    fn size(&self) -> Size {
        Size::new(WIDTH, HEIGHT)
    }
}

impl DrawTarget for Eink {
    type Color = BinaryColor;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        self.frame.draw_iter(pixels)
    }

    fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
        self.frame.clear_byte(match color {
            BinaryColor::On => 0x00,
            BinaryColor::Off => 0xFF,
        });
        Ok(())
    }
}

#[derive(Debug, defmt::Format)]
pub enum PartialUpdateError {
    InvalidRegion,
    OutOfMemory,
    NeedsFullRefresh,
    Panel(Error),
}

/// Heap-backed drawing target borrowing the display until dropped.
/// `(0, 0)` is the top-left of the requested rectangle.
pub struct PartialUpdate<'a> {
    eink: &'a mut Eink,
    x: u32,
    y: u32,
    size: Size,
    stride: usize,
    frame: Vec<u8>,
}

impl PartialUpdate<'_> {
    /// Refresh the requested region. A successful [`Eink::flush`] must establish
    /// the base frame after startup, wakeup, or an interrupted refresh.
    pub async fn flush(&mut self) -> Result<(), PartialUpdateError> {
        if !self.eink.has_base_frame {
            return Err(PartialUpdateError::NeedsFullRefresh);
        }
        self.eink.has_base_frame = false;
        self.refresh_window()
            .await
            .map_err(PartialUpdateError::Panel)?;
        self.eink.has_base_frame = true;
        Ok(())
    }

    async fn refresh_window(&mut self) -> Result<(), Error> {
        let x_start = self.x / 8 * 8;
        let x_end = self.x + self.size.width - 1;
        let y_end = self.y + self.size.height - 1;
        let byte_start = (x_start / 8) as usize;
        let first_mask = 0xff >> (self.x % 8);
        let last_mask = 0xff << (7 - x_end % 8);
        let last = self.stride - 1;
        let displayed_rows = self
            .eink
            .displayed
            .chunks_exact_mut(ROW_BYTES)
            .skip(self.y as usize);
        for (frame, displayed) in self.frame.chunks_exact_mut(self.stride).zip(displayed_rows) {
            frame[0] = (frame[0] & first_mask) | (displayed[byte_start] & !first_mask);
            frame[last] = (frame[last] & last_mask) | (displayed[byte_start + last] & !last_mask);
        }

        let driver = &mut self.eink.driver;
        let bus = driver.bus_mut();
        // Waveshare V4 resets before setting the window and writing new pixels.
        bus.hard_reset(&mut Delay, 10).await?;
        bus.wait_busy(true).await?;
        configure_panel(bus, 0x80).await?;
        driver.set_window(x_start, self.y, x_end, y_end).await?;
        driver.set_cursor(x_start, self.y).await?;
        driver
            .write_frame(ColorChannel::BlackWhite, &self.frame)
            .await?;

        let bus = driver.bus_mut();
        bus.send_command_with_data(cmd::UPDATE_DISPLAY_CTRL2, &[0xff])
            .await?;
        bus.send_command(cmd::MASTER_ACTIVATE).await?;
        Timer::after_millis(1).await;
        bus.wait_busy(true).await?;

        // Keep both RAM planes in sync with the new image for the next partial refresh.
        write_panel_planes(driver, x_start, self.y, &self.frame).await?;
        let displayed_rows = self
            .eink
            .displayed
            .chunks_exact_mut(ROW_BYTES)
            .skip(self.y as usize);
        for (frame, displayed) in self.frame.chunks_exact(self.stride).zip(displayed_rows) {
            displayed[byte_start..byte_start + self.stride].copy_from_slice(frame);
        }
        Ok(())
    }
}

impl OriginDimensions for PartialUpdate<'_> {
    fn size(&self) -> Size {
        self.size
    }
}

impl DrawTarget for PartialUpdate<'_> {
    type Color = BinaryColor;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        let mut frame =
            PageBuffer::new(&mut self.frame, self.stride as u32 * 8, self.size.height, 0);
        for Pixel(point, color) in pixels {
            let (x, y) = (point.x as u32, point.y as u32);
            if x < self.size.width && y < self.size.height {
                let black = color == BinaryColor::On;
                frame.set_pixel(x + self.x % 8, y, black);
                self.eink.frame.set_pixel(self.x + x, self.y + y, black);
            }
        }
        Ok(())
    }
}

async fn configure_panel(bus: &mut DisplayBus, border_waveform: u8) -> Result<(), Error> {
    let [gates_low, gates_high] = ((HEIGHT - 1) as u16).to_le_bytes();
    bus.send_command_with_data(cmd::DRIVER_CONTROL, &[gates_low, gates_high, 0])
        .await?;
    bus.send_command_with_data(cmd::DATA_ENTRY_MODE, &[0x03])
        .await?;
    bus.send_command_with_data(cmd::DISPLAY_UPDATE_CTRL1, &[0x00, 0x80])
        .await?;
    bus.send_command_with_data(cmd::TEMP_CONTROL, &[0x80])
        .await?;
    bus.send_command_with_data(cmd::BORDER_WAVEFORM_CONTROL, &[border_waveform])
        .await
}

async fn write_panel_planes(
    driver: &mut PanelDriver,
    x: u32,
    y: u32,
    frame: &[u8],
) -> Result<(), Error> {
    driver.set_cursor(x, y).await?;
    driver.write_frame(ColorChannel::BlackWhite, frame).await?;
    driver.set_cursor(x, y).await?;
    driver.write_frame(ColorChannel::RedYellow, frame).await
}

// epdsi sets DC before taking the SPI mutex. These writes only preload the
// GPIO output latch. P0.23 stays an input until the e-ink CS hook owns the bus.
struct DataCommand;

impl ErrorType for DataCommand {
    type Error = Infallible;
}

impl OutputPin for DataCommand {
    fn set_low(&mut self) -> Result<(), Self::Error> {
        pac::P0.outclr().write(|w| w.set_pin(DC_PIN, true));
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), Self::Error> {
        pac::P0.outset().write(|w| w.set_pin(DC_PIN, true));
        Ok(())
    }
}

struct Busy(Input<'static>);

impl ErrorType for Busy {
    type Error = Infallible;
}

impl InputPin for Busy {
    fn is_high(&mut self) -> Result<bool, Self::Error> {
        let high = self.0.is_high();
        info!("E-ink BUSY high: {}", high);
        Ok(high)
    }

    fn is_low(&mut self) -> Result<bool, Self::Error> {
        let low = self.0.is_low();
        info!("E-ink BUSY low: {}", low);
        Ok(low)
    }
}

impl Wait for Busy {
    async fn wait_for_high(&mut self) -> Result<(), Self::Error> {
        self.0.wait_for_high().await;
        Ok(())
    }

    async fn wait_for_low(&mut self) -> Result<(), Self::Error> {
        defmt::trace!("E-ink BUSY high before idle wait: {}", self.0.is_high());
        self.0.wait_for_low().await;
        defmt::trace!("E-ink BUSY released");
        Ok(())
    }

    async fn wait_for_rising_edge(&mut self) -> Result<(), Self::Error> {
        self.0.wait_for_rising_edge().await;
        Ok(())
    }

    async fn wait_for_falling_edge(&mut self) -> Result<(), Self::Error> {
        self.0.wait_for_falling_edge().await;
        Ok(())
    }

    async fn wait_for_any_edge(&mut self) -> Result<(), Self::Error> {
        self.0.wait_for_any_edge().await;
        Ok(())
    }
}

struct ChipSelect {
    pin: Output<'static>,
    miso_psel: shared::regs::Psel,
    miso_config: gpio::regs::PinCnf,
}

impl ErrorType for ChipSelect {
    type Error = Infallible;
}

impl OutputPin for ChipSelect {
    fn set_low(&mut self) -> Result<(), Self::Error> {
        // SpiDevice holds the bus mutex here, so both CAN chip selects are high.
        cortex_m::asm::delay(CAN_SDO_RELEASE_CYCLES);
        let spi = pac::SPIM3;
        spi.enable()
            .write(|w| w.set_enable(spim::vals::Enable::Disabled));
        spi.psel()
            .miso()
            .modify(|w| w.set_connect(shared::vals::Connect::Disconnected));
        pac::P0.pin_cnf(DC_PIN).write(|w| {
            w.set_dir(gpio::vals::Dir::Output);
            w.set_input(gpio::vals::Input::Disconnect);
            w.set_drive(gpio::vals::Drive::H0h1);
        });
        spi.enable()
            .write(|w| w.set_enable(spim::vals::Enable::Enabled));
        warn!("chip select assert");
        self.pin.set_low();
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), Self::Error> {
        let spi = pac::SPIM3;
        // SpiDevice also calls this on cancellation. Stop EasyDMA before
        // changing the pin assignment if the write future was dropped.
        if spi.events_end().read() == 0 {
            spi.events_stopped().write_value(0);
            spi.tasks_stop().write_value(1);
            while spi.events_stopped().read() == 0 {}
        }
        warn!("chip select deassert");
        self.pin.set_high();
        spi.enable()
            .write(|w| w.set_enable(spim::vals::Enable::Disabled));
        pac::P0.pin_cnf(DC_PIN).write_value(self.miso_config);
        spi.psel().miso().write_value(self.miso_psel);
        spi.enable()
            .write(|w| w.set_enable(spim::vals::Enable::Enabled));
        Ok(())
    }
}

struct Reset(Output<'static>);

impl ErrorType for Reset {
    type Error = Infallible;
}

impl OutputPin for Reset {
    fn set_low(&mut self) -> Result<(), Self::Error> {
        // Waveshare's HAT uses a 2 ms pulse. Holding RST low for epdsi's
        // full 10 ms delay can cut panel power on the HAT.
        self.0.set_low();
        block_for(Duration::from_millis(2));
        self.0.set_high();
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), Self::Error> {
        self.0.set_high();
        Ok(())
    }
}
